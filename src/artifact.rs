use crate::ast::Pos;
use crate::builtins::Builtin;
use crate::bytecode::{Chunk, Op, PatRule};
use crate::edn_codec::{
    check_text_limits, find_field, is_eof_blank, unescape_str, write_char, write_float, write_str,
};
#[cfg(feature = "io")]
use crate::edn_codec::{
    decode_record_key, decode_tuple_items, decode_variant_parts, write_key, write_record_key,
    write_tuple, write_variant,
};
use crate::eval::Program;
#[cfg(feature = "io")]
use crate::eval::{CallFrame, FinallyPending, HandlerFrame};
#[cfg(feature = "io")]
use crate::io::{CachedSnapshot, CommandSig, CommandType, ContFrame, IoCache, Journal};
use crate::signature::{BoundaryType, Effects, KeyType, Signature};
use crate::syntax::SourceLimits;
use crate::value::Value;
#[cfg(feature = "io")]
use crate::value::{Callable, Func, IoVal};
#[cfg(feature = "pipe")]
use crate::value::{
    Pipe, PipeHead, PipeNode, PipeStage, PipeTerminal, PipeVal, StageArg, StageArgReader,
};
use crate::CompiledFn;
use clojure_reader::parse::{parse, Node, NodeKind, SourceReader};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

const ARTIFACT_VERSION: i64 = 3;
#[cfg(feature = "io")]
const CACHE_VERSION: i64 = 2;

/// Error returned when decoding a serialized bytecode artifact or [`IoCache`] snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArtifactError {
    TooLarge,
    TooDeep,
    Parse(String),
    UnsupportedVersion(i64),
    InvalidFormat(String),
}

impl fmt::Display for ArtifactError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ArtifactError::TooLarge => write!(f, "artifact exceeds maximum byte length"),
            ArtifactError::TooDeep => write!(f, "artifact exceeds maximum nesting depth"),
            ArtifactError::Parse(msg) => write!(f, "artifact parse error: {msg}"),
            ArtifactError::UnsupportedVersion(v) => {
                write!(f, "unsupported artifact format version {v}")
            }
            ArtifactError::InvalidFormat(msg) => write!(f, "invalid artifact format: {msg}"),
        }
    }
}

impl std::error::Error for ArtifactError {}

pub(crate) fn fn_to_text(f: &CompiledFn) -> String {
    let mut out = String::new();
    out.push_str("{:version ");
    out.push_str(&ARTIFACT_VERSION.to_string());
    out.push_str(" :name ");
    write_str(&mut out, f.name());
    out.push_str(" :expanded ");
    write_str(&mut out, f.expanded());
    out.push_str(" :signature {:params [");
    for (i, p) in f.signature.params.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        write_boundary_type(&mut out, p);
    }
    out.push_str("] :ret ");
    write_boundary_type(&mut out, &f.signature.ret);
    out.push_str(" :ret_optional ");
    out.push_str(if f.signature.ret_optional {
        "true"
    } else {
        "false"
    });
    #[cfg(feature = "io")]
    {
        out.push_str(" :ret_io ");
        out.push_str(if f.signature.ret_io { "true" } else { "false" });
    }
    out.push_str(" :effects {:io ");
    out.push_str(if f.signature.effects.io {
        "true"
    } else {
        "false"
    });
    out.push_str(" :fails [");
    for (i, ty) in f.signature.effects.fails.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        write_boundary_type(&mut out, ty);
    }
    out.push_str("]}");
    out.push('}');
    #[cfg(feature = "io")]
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
    #[cfg(feature = "pipe")]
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

fn write_boundary_type(out: &mut String, ty: &BoundaryType) {
    match ty {
        BoundaryType::Int => write_str(out, "int"),
        BoundaryType::Float => write_str(out, "float"),
        BoundaryType::Bool => write_str(out, "bool"),
        BoundaryType::Text => write_str(out, "text"),
        BoundaryType::Unit => write_str(out, "unit"),
        BoundaryType::Option(inner) => {
            out.push_str("[\"option\" ");
            write_boundary_type(out, inner);
            out.push(']');
        }
        BoundaryType::List(elem) => {
            out.push_str("[\"list\" ");
            write_boundary_type(out, elem);
            out.push(']');
        }
        BoundaryType::Tuple(items) => {
            out.push_str("[\"tuple\" [");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_boundary_type(out, item);
            }
            out.push_str("]]");
        }
        BoundaryType::Map(k, v) => {
            out.push_str("[\"map\" ");
            write_str(out, k.name());
            out.push(' ');
            write_boundary_type(out, v);
            out.push(']');
        }
        BoundaryType::Set(k) => {
            out.push_str("[\"set\" ");
            write_str(out, k.name());
            out.push(']');
        }
        BoundaryType::Record(fields) => write_boundary_record(out, "record", fields),
        BoundaryType::OpenRecord(fields) => write_boundary_record(out, "open_record", fields),
        BoundaryType::Enum { name, variants } => {
            out.push_str("[\"enum\" ");
            write_str(out, name);
            out.push_str(" [");
            for (i, (tag, payload)) in variants.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                out.push('[');
                write_str(out, tag);
                out.push(' ');
                match payload {
                    Some(ty) => write_boundary_type(out, ty),
                    None => out.push_str("nil"),
                }
                out.push(']');
            }
            out.push_str("]]");
        }
        #[cfg(feature = "pipe")]
        BoundaryType::Pipe(elem) => {
            out.push_str("[\"pipe\" ");
            write_boundary_type(out, elem);
            out.push(']');
        }
    }
}

fn write_boundary_record(out: &mut String, tag: &str, fields: &BTreeMap<String, BoundaryType>) {
    out.push('[');
    write_str(out, tag);
    out.push_str(" [");
    for (i, (k, v)) in fields.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push('[');
        write_str(out, k);
        out.push(' ');
        write_boundary_type(out, v);
        out.push(']');
    }
    out.push_str("]]");
}

#[cfg(feature = "io")]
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
    out.push('}');
}

#[cfg(feature = "io")]
fn write_cmd_type(out: &mut String, ty: &CommandType) {
    match ty {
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
        CommandType::List(elem) => {
            out.push_str("[\"list\" ");
            write_cmd_type(out, elem);
            out.push(']');
        }
        CommandType::Map(k, v) => {
            out.push_str("[\"map\" ");
            let kname = match k {
                KeyType::Int => "int",
                KeyType::Bool => "bool",
                KeyType::Text => "text",
            };
            write_str(out, kname);
            out.push(' ');
            write_cmd_type(out, v);
            out.push(']');
        }
        CommandType::Tuple(items) => {
            out.push_str("[\"tuple\" [");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_cmd_type(out, item);
            }
            out.push_str("]]");
        }
        CommandType::Record(fields) => write_cmd_record(out, "record", fields),
        CommandType::OpenRecord(fields) => write_cmd_record(out, "open_record", fields),
        CommandType::Any => out.push_str("[\"any\"]"),
    }
}

#[cfg(feature = "io")]
fn write_cmd_record(out: &mut String, tag: &str, fields: &BTreeMap<String, CommandType>) {
    out.push('[');
    write_str(out, tag);
    out.push_str(" [");
    for (i, (k, v)) in fields.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push('[');
        write_str(out, k);
        out.push(' ');
        write_cmd_type(out, v);
        out.push(']');
    }
    out.push_str("]]");
}

#[cfg(feature = "io")]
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

#[cfg(feature = "io")]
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
        write_op(out, op);
        out.push(']');
    }
    out.push_str("]}");
}

fn write_op(out: &mut String, op: &Op) {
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
        Op::LoadText(s) => {
            out.push_str("[\"text\" ");
            write_str(out, s);
            out.push(']');
        }
        Op::LoadUnit => out.push_str("[\"unit\"]"),
        Op::LoadNil => out.push_str("[\"nil\"]"),
        Op::LoadConst(v) => {
            out.push_str("[\"const\" ");
            write_const_value(out, v);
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
        Op::LoadBuiltin(b) => {
            out.push_str("[\"load_builtin\" ");
            write_str(out, b.name());
            out.push(']');
        }
        #[cfg(feature = "io")]
        Op::LoadCommand(name) => {
            out.push_str("[\"load_command\" ");
            write_str(out, name);
            out.push(']');
        }
        #[cfg(feature = "pipe")]
        Op::LoadPipeSource(name) => {
            out.push_str("[\"load_pipe_source\" ");
            write_str(out, name);
            out.push(']');
        }
        Op::MakeClosure {
            chunk_id,
            capture_slots,
            move_captures,
        } => {
            let has_moves = move_captures.iter().any(|&m| m);
            if has_moves {
                out.push_str("[\"closure_move\" ");
            } else {
                out.push_str("[\"closure\" ");
            }
            out.push_str(&chunk_id.to_string());
            out.push_str(" [");
            for (i, s) in capture_slots.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                out.push_str(&s.to_string());
            }
            if has_moves {
                out.push_str("] [");
                for (i, &m) in move_captures.iter().enumerate() {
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
        Op::MakeRecord(keys) => {
            out.push_str("[\"record\" [");
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_str(out, k);
            }
            out.push_str("]]");
        }
        Op::MakeVariant {
            enum_name,
            tag,
            has_payload,
        } => {
            out.push_str("[\"variant\" ");
            write_str(out, enum_name);
            out.push(' ');
            write_str(out, tag);
            out.push(' ');
            out.push_str(if *has_payload { "true" } else { "false" });
            out.push(']');
        }
        Op::GetField(field) => {
            out.push_str("[\"get_field\" ");
            write_str(out, field);
            out.push(']');
        }
        Op::SetFields(keys) => {
            out.push_str("[\"set_fields\" [");
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_str(out, k);
            }
            out.push_str("]]");
        }
        Op::UpdateField(field) => {
            out.push_str("[\"update_field\" ");
            write_str(out, field);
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
            write_pat_rule(out, rule);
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
        Op::TryOption => out.push_str("[\"try_option\"]"),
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
        #[cfg(feature = "io")]
        Op::WrapIoDone => out.push_str("[\"wrap_io_done\"]"),
        Op::Return => out.push_str("[\"ret\"]"),
    }
}

fn write_pat_rule(out: &mut String, rule: &PatRule) {
    match rule {
        PatRule::Wild => out.push_str("[\"wild\"]"),
        PatRule::Var(s) => {
            out.push_str("[\"var\" ");
            out.push_str(&s.to_string());
            out.push(']');
        }
        PatRule::Int(n) => {
            out.push_str("[\"int\" ");
            out.push_str(&n.to_string());
            out.push(']');
        }
        PatRule::Bool(b) => {
            out.push_str("[\"bool\" ");
            out.push_str(if *b { "true" } else { "false" });
            out.push(']');
        }
        PatRule::Text(s) => {
            out.push_str("[\"text\" ");
            write_str(out, s);
            out.push(']');
        }
        PatRule::Char(c) => {
            out.push_str("[\"char\" ");
            write_char(out, *c);
            out.push(']');
        }
        PatRule::EmptyList => out.push_str("[\"empty\"]"),
        PatRule::Cons(h, t) => {
            out.push_str("[\"cons\" ");
            write_pat_rule(out, h);
            out.push(' ');
            write_pat_rule(out, t);
            out.push(']');
        }
        PatRule::Unit => out.push_str("[\"unit\"]"),
        PatRule::Nil => out.push_str("[\"nil\"]"),
        PatRule::Some(inner) => {
            out.push_str("[\"some\" ");
            write_pat_rule(out, inner);
            out.push(']');
        }
        PatRule::Tuple(rules) => {
            out.push_str("[\"tuple\" [");
            for (i, r) in rules.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_pat_rule(out, r);
            }
            out.push_str("]]");
        }
        PatRule::Record(fields) => {
            out.push_str("[\"record\" [");
            for (i, (k, r)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                out.push('[');
                write_str(out, k);
                out.push(' ');
                write_pat_rule(out, r);
                out.push(']');
            }
            out.push_str("]]");
        }
        PatRule::Variant {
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
                write_pat_rule(out, inner);
            }
            out.push(']');
        }
        PatRule::TypeCheck(bt, inner) => {
            out.push_str("[\"type_check\" ");
            write_boundary_type(out, bt);
            out.push(' ');
            write_pat_rule(out, inner);
            out.push(']');
        }
    }
}

#[cfg(feature = "io")]
pub(crate) fn cache_to_text(cache: &IoCache) -> String {
    let mut out = String::new();
    out.push_str("{:version ");
    out.push_str(&CACHE_VERSION.to_string());
    out.push_str(" :snapshot ");
    match &cache.snapshot {
        None => out.push_str("nil"),
        Some(snap) => {
            out.push_str("{:chunks_digest ");
            out.push_str(&snap.chunks_digest.to_string());
            out.push_str(" :args [");
            for (i, a) in snap.args.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value(&mut out, a);
            }
            out.push_str("] :journal ");
            out.push_str(&snap.journal.to_text());
            #[cfg(feature = "pipe")]
            match &snap.pending_pipe {
                Some(term) => {
                    out.push_str(" :pending_pipe ");
                    write_pipe_terminal(&mut out, term);
                }
                None => write_pending_command(&mut out, snap),
            }
            #[cfg(not(feature = "pipe"))]
            write_pending_command(&mut out, snap);
            out.push_str(" :conts [");
            for (i, c) in snap.conts.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_cont_frame(&mut out, c);
            }
            out.push_str("]}");
        }
    }
    out.push('}');
    out
}

#[cfg(feature = "io")]
fn write_pending_command(out: &mut String, snap: &CachedSnapshot) {
    out.push_str(" :pending_name ");
    write_str(out, &snap.pending_name);
    out.push_str(" :pending_args [");
    for (i, a) in snap.pending_args.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        write_rt_value(out, a);
    }
    out.push(']');
}

#[cfg(feature = "io")]
fn write_cont_frame(out: &mut String, frame: &ContFrame) {
    match frame {
        ContFrame::Then(func) => {
            out.push_str("[\"then\" ");
            write_func(out, func);
            out.push(']');
        }
        ContFrame::Map(func) => {
            out.push_str("[\"map\" ");
            write_func(out, func);
            out.push(']');
        }
        ContFrame::Catch(func) => {
            out.push_str("[\"catch\" ");
            write_func(out, func);
            out.push(']');
        }
        ContFrame::All { done, remaining } => {
            out.push_str("[\"all\" [");
            for (i, v) in done.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value(out, v);
            }
            out.push_str("] [");
            for (i, io) in remaining.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_io_val(out, io);
            }
            out.push_str("]]");
        }
        ContFrame::ResumeVm {
            frames,
            stack,
            wrap_done,
        } => {
            out.push_str("[\"resume_vm\" [");
            for (i, f) in frames.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_call_frame(out, f);
            }
            out.push_str("] [");
            for (i, v) in stack.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value(out, v);
            }
            out.push_str("] ");
            out.push_str(if *wrap_done { "true" } else { "false" });
            out.push(']');
        }
    }
}

#[cfg(feature = "io")]
fn write_handler_frame(out: &mut String, h: &HandlerFrame) {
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
                    write_rt_value(out, v);
                    out.push(']');
                }
                FinallyPending::Fail(v) => {
                    out.push_str("[\"fail\" ");
                    write_rt_value(out, v);
                    out.push(']');
                }
                FinallyPending::TryNil => out.push_str("[\"try_nil\"]"),
            }
            out.push(' ');
            out.push_str(&stack_len.to_string());
            out.push(']');
        }
    }
}

#[cfg(feature = "io")]
fn write_call_frame(out: &mut String, frame: &CallFrame) {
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
                write_rt_value(out, v);
            }
            out.push_str("] ");
            out.push_str(&stack_base.to_string());
            out.push_str(" [");
            for (i, h) in handlers.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_handler_frame(out, h);
            }
            out.push_str("]]");
        }
        CallFrame::MapLoop {
            func,
            items,
            index,
            out: mapped_out,
            pos,
        } => {
            out.push_str("[\"map_loop\" ");
            write_rt_value(out, func);
            out.push_str(" [");
            for (i, v) in items.as_slice().iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value(out, v);
            }
            out.push_str("] ");
            out.push_str(&index.to_string());
            out.push_str(" [");
            for (i, v) in mapped_out.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value(out, v);
            }
            out.push_str("] [");
            out.push_str(&pos.line.to_string());
            out.push(' ');
            out.push_str(&pos.col.to_string());
            out.push_str("]]");
        }
        CallFrame::FilterLoop {
            func,
            items,
            index,
            out: filtered_out,
            pending,
            pos,
        } => {
            out.push_str("[\"filter_loop\" ");
            write_rt_value(out, func);
            out.push_str(" [");
            for (i, v) in items.as_slice().iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value(out, v);
            }
            out.push_str("] ");
            out.push_str(&index.to_string());
            out.push_str(" [");
            for (i, v) in filtered_out.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value(out, v);
            }
            out.push_str("] ");
            match pending {
                None => out.push_str("[\"none\"]"),
                Some(v) => {
                    out.push_str("[\"some\" ");
                    write_rt_value(out, v);
                    out.push(']');
                }
            }
            out.push_str(" [");
            out.push_str(&pos.line.to_string());
            out.push(' ');
            out.push_str(&pos.col.to_string());
            out.push_str("]]");
        }
        CallFrame::FoldLoop {
            func,
            items,
            index,
            pos,
        } => {
            out.push_str("[\"fold_loop\" ");
            write_rt_value(out, func);
            out.push_str(" [");
            for (i, v) in items.as_slice().iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value(out, v);
            }
            out.push_str("] ");
            out.push_str(&index.to_string());
            out.push_str(" [");
            out.push_str(&pos.line.to_string());
            out.push(' ');
            out.push_str(&pos.col.to_string());
            out.push_str("]]");
        }
        CallFrame::UpdateMap {
            map,
            key,
            pending,
            pos,
        } => {
            out.push_str("[\"update_map\" ");
            write_rt_value(out, &Value::Map(map.clone()));
            out.push(' ');
            write_key(out, key);
            out.push(' ');
            match pending {
                None => out.push_str("[\"none\"]"),
                Some((func, arg)) => {
                    out.push_str("[\"some\" ");
                    write_rt_value(out, func);
                    out.push(' ');
                    write_rt_value(out, arg);
                    out.push(']');
                }
            }
            out.push_str(" [");
            out.push_str(&pos.line.to_string());
            out.push(' ');
            out.push_str(&pos.col.to_string());
            out.push_str("]]");
        }
        CallFrame::UpdateRecord {
            record,
            field,
            pending,
            pos,
        } => {
            out.push_str("[\"update_record\" ");
            write_rt_value(out, &Value::Record(Arc::clone(record)));
            out.push(' ');
            write_str(out, field);
            out.push(' ');
            match pending {
                None => out.push_str("[\"none\"]"),
                Some((func, arg)) => {
                    out.push_str("[\"some\" ");
                    write_rt_value(out, func);
                    out.push(' ');
                    write_rt_value(out, arg);
                    out.push(']');
                }
            }
            out.push_str(" [");
            out.push_str(&pos.line.to_string());
            out.push(' ');
            out.push_str(&pos.col.to_string());
            out.push_str("]]");
        }
    }
}

#[cfg(feature = "io")]
fn write_func(out: &mut String, func: &Func) {
    match &func.0 {
        Callable::Closure { chunk_id, captures } => {
            out.push_str("[\"closure\" ");
            out.push_str(&chunk_id.to_string());
            out.push_str(" [");
            for (i, v) in captures.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value(out, v);
            }
            out.push_str("]]");
        }
        Callable::Builtin(b) => {
            out.push_str("[\"builtin\" ");
            write_str(out, b.name());
            out.push(']');
        }
        #[cfg(feature = "io")]
        Callable::Command(name) => {
            out.push_str("[\"command\" ");
            write_str(out, name);
            out.push(']');
        }
        #[cfg(feature = "pipe")]
        Callable::PipeSource(name) => {
            out.push_str("[\"pipe_source\" ");
            write_str(out, name);
            out.push(']');
        }
    }
}

#[cfg(feature = "pipe")]
fn write_pipe_val(out: &mut String, pipe: &PipeVal) {
    let nodes = pipe_node_table(pipe);
    out.push_str("[\"pipes\" [");
    for (i, node) in nodes.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        write_pipe_node(out, node);
    }
    out.push_str("] ");
    out.push_str(&(nodes.len() - 1).to_string());
    out.push(']');
}

#[cfg(feature = "pipe")]
pub(crate) fn pipe_node_table(pipe: &PipeVal) -> Vec<PipeNode<'_>> {
    pipe.node_table(
        |head, inputs| {
            let mut form = String::new();
            write_pipe_head(&mut form, head, inputs);
            form
        },
        |stage| {
            let mut form = String::new();
            write_pipe_stage(&mut form, stage);
            form
        },
    )
}

#[cfg(feature = "pipe")]
fn write_pipe_node(out: &mut String, node: &PipeNode<'_>) {
    let stages = match node {
        PipeNode::Chain {
            head,
            inputs,
            stages,
        } if stages.is_empty() => {
            write_pipe_head(out, head, inputs);
            return;
        }
        PipeNode::Chain {
            head,
            inputs,
            stages,
        } => {
            out.push_str("[\"chain\" ");
            write_pipe_head(out, head, inputs);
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
        write_pipe_stage(out, stage);
    }
    out.push_str("]]");
}

#[cfg(feature = "pipe")]
fn write_pipe_stage(out: &mut String, stage: &PipeStage) {
    out.push_str("[\"");
    out.push_str(stage.tag());
    out.push('"');
    for arg in stage.args().as_slice() {
        out.push(' ');
        match *arg {
            StageArg::Func(f) => write_func(out, f),
            StageArg::Value(v) => write_rt_value(out, v),
            StageArg::Int(n) => out.push_str(&n.to_string()),
        }
    }
    out.push(']');
}

#[cfg(feature = "pipe")]
fn write_node_indices(out: &mut String, indices: &[usize]) {
    for (i, index) in indices.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(&index.to_string());
    }
}

#[cfg(feature = "pipe")]
fn write_pipe_head(out: &mut String, head: &PipeHead, inputs: &[usize]) {
    match head {
        PipeHead::FromList(l) => {
            out.push_str("[\"from_list\" [");
            for (i, v) in l.as_slice().iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value(out, v);
            }
            out.push_str("]]");
        }
        PipeHead::Empty => out.push_str("[\"empty\"]"),
        PipeHead::Once(v) => {
            out.push_str("[\"once\" ");
            write_rt_value(out, v);
            out.push(']');
        }
        PipeHead::Iterate { init, step } => {
            out.push_str("[\"iterate\" ");
            write_rt_value(out, init);
            out.push(' ');
            write_func(out, step);
            out.push(']');
        }
        PipeHead::Unfold { seed, step } => {
            out.push_str("[\"unfold\" ");
            write_rt_value(out, seed);
            out.push(' ');
            write_func(out, step);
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
                write_rt_value(out, a);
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

#[cfg(feature = "pipe")]
fn write_pipe_terminal(out: &mut String, term: &PipeTerminal) {
    match term {
        PipeTerminal::Fold { pipe, init, step } => {
            out.push_str("[\"fold\" ");
            write_pipe_val(out, pipe);
            out.push(' ');
            write_rt_value(out, init);
            out.push(' ');
            write_func(out, step);
            out.push(']');
        }
        PipeTerminal::Collect(pipe) => {
            out.push_str("[\"collect\" ");
            write_pipe_val(out, pipe);
            out.push(']');
        }
        PipeTerminal::First(pipe) => {
            out.push_str("[\"first\" ");
            write_pipe_val(out, pipe);
            out.push(']');
        }
        PipeTerminal::Count(pipe) => {
            out.push_str("[\"count\" ");
            write_pipe_val(out, pipe);
            out.push(']');
        }
        PipeTerminal::ForEach { pipe, action } => {
            out.push_str("[\"for_each\" ");
            write_pipe_val(out, pipe);
            out.push(' ');
            write_func(out, action);
            out.push(']');
        }
    }
}

#[cfg(feature = "io")]
fn write_io_val(out: &mut String, io: &IoVal) {
    match io {
        IoVal::Done(v) => {
            out.push_str("[\"done\" ");
            write_rt_value(out, v);
            out.push(']');
        }
        IoVal::Fail(s) => {
            out.push_str("[\"fail\" ");
            write_str(out, s);
            out.push(']');
        }
        IoVal::Command { name, args } => {
            out.push_str("[\"cmd\" ");
            write_str(out, name);
            out.push_str(" [");
            for (i, a) in args.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value(out, a);
            }
            out.push_str("]]");
        }
        IoVal::Then(inner, k) => {
            out.push_str("[\"then\" ");
            write_io_val(out, inner);
            out.push(' ');
            write_func(out, k);
            out.push(']');
        }
        IoVal::Map(inner, f) => {
            out.push_str("[\"map\" ");
            write_io_val(out, inner);
            out.push(' ');
            write_func(out, f);
            out.push(']');
        }
        IoVal::Catch(inner, h) => {
            out.push_str("[\"catch\" ");
            write_io_val(out, inner);
            out.push(' ');
            write_func(out, h);
            out.push(']');
        }
        IoVal::All(items) => {
            out.push_str("[\"all\" [");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_io_val(out, item);
            }
            out.push_str("]]");
        }
        #[cfg(feature = "pipe")]
        IoVal::Pipe(term) => {
            out.push_str("[\"pipe\" ");
            write_pipe_terminal(out, term);
            out.push(']');
        }
    }
}

#[cfg(feature = "io")]
fn write_rt_value(out: &mut String, v: &Value) {
    match v {
        Value::Int(n) => out.push_str(&n.to_string()),
        Value::Float(x) => write_float(out, *x),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Text(s) => write_str(out, s),
        Value::Char(c) => write_char(out, *c),
        Value::Unit => out.push_str("unit"),
        Value::Option(None) => out.push_str("nil"),
        Value::Option(Some(inner)) => {
            out.push_str("(some ");
            write_rt_value(out, inner);
            out.push(')');
        }
        Value::Variant(variant) => write_variant(
            out,
            &variant.enum_name,
            &variant.tag,
            variant.payload.as_ref(),
            write_rt_value,
        ),
        Value::List(l) => {
            out.push('[');
            for (i, item) in l.as_slice().iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_rt_value(out, item);
            }
            out.push(']');
        }
        Value::Tuple(items) => write_tuple(out, items, write_rt_value),
        Value::Map(m) => {
            out.push('{');
            for (i, (k, val)) in m.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_key(out, k);
                out.push(' ');
                write_rt_value(out, val);
            }
            out.push('}');
        }
        Value::Record(r) => {
            out.push('{');
            for (i, (k, val)) in r.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_record_key(out, k);
                out.push(' ');
                write_rt_value(out, val);
            }
            out.push('}');
        }
        Value::Set(s) => {
            out.push_str("#{");
            for (i, k) in s.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_key(out, k);
            }
            out.push('}');
        }
        Value::Func(func) => {
            out.push_str("(func ");
            write_func(out, func);
            out.push(')');
        }
        #[cfg(feature = "io")]
        Value::Io(io) => {
            out.push_str("(io ");
            write_io_val(out, &io.0);
            out.push(')');
        }
        #[cfg(feature = "pipe")]
        Value::Pipe(pipe) => {
            out.push_str("(pipe ");
            write_pipe_val(out, &pipe.0);
            out.push(')');
        }
    }
}

fn parse_single_root<'a>(text: &'a str, limits: SourceLimits) -> Result<Node<'a>, ArtifactError> {
    check_text_limits(text, limits.max_bytes, limits.max_nesting).map_err(|deep| {
        if deep {
            ArtifactError::TooDeep
        } else {
            ArtifactError::TooLarge
        }
    })?;
    let mut reader = SourceReader::new(text);
    let node = parse(&mut reader).map_err(|e| ArtifactError::Parse(format!("{:?}", e.code)))?;
    let next = parse(&mut reader).map_err(|e| ArtifactError::Parse(format!("{:?}", e.code)))?;
    if !is_eof_blank(&next, text) {
        return Err(ArtifactError::InvalidFormat(
            "unexpected trailing data".to_string(),
        ));
    }
    Ok(node)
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

fn decode_key_type(node: &Node) -> Result<KeyType, ArtifactError> {
    let NodeKind::Str(raw) = &node.kind else {
        return Err(ArtifactError::InvalidFormat("expected key type".into()));
    };
    match decode_esc(raw)?.as_str() {
        "int" => Ok(KeyType::Int),
        "bool" => Ok(KeyType::Bool),
        "text" => Ok(KeyType::Text),
        other => Err(ArtifactError::InvalidFormat(format!(
            "invalid key type `{other}`"
        ))),
    }
}

fn decode_boundary(name: &str) -> Result<BoundaryType, ArtifactError> {
    match name {
        "int" => Ok(BoundaryType::Int),
        "float" => Ok(BoundaryType::Float),
        "bool" => Ok(BoundaryType::Bool),
        "text" => Ok(BoundaryType::Text),
        "unit" => Ok(BoundaryType::Unit),
        other => Err(ArtifactError::InvalidFormat(format!(
            "unknown boundary type `{other}`"
        ))),
    }
}

fn decode_boundary_node(node: &Node) -> Result<BoundaryType, ArtifactError> {
    match &node.kind {
        NodeKind::Str(s) => decode_boundary(&decode_esc(s)?),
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
                "option" if items.len() == 2 => {
                    Ok(BoundaryType::option(decode_boundary_node(&items[1])?))
                }
                "list" if items.len() == 2 => {
                    Ok(BoundaryType::list(decode_boundary_node(&items[1])?))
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
                    let mut tys = Vec::with_capacity(tnodes.len());
                    for tn in tnodes {
                        tys.push(decode_boundary_node(tn)?);
                    }
                    Ok(BoundaryType::tuple(tys))
                }
                "map" if items.len() == 3 => Ok(BoundaryType::map(
                    decode_key_type(&items[1])?,
                    decode_boundary_node(&items[2])?,
                )),
                "set" if items.len() == 2 => Ok(BoundaryType::set(decode_key_type(&items[1])?)),
                "record" if items.len() == 2 => Ok(BoundaryType::record(
                    decode_boundary_record_fields(&items[1])?,
                )),
                "open_record" if items.len() == 2 => Ok(BoundaryType::open_record(
                    decode_boundary_record_fields(&items[1])?,
                )),
                "enum" if items.len() == 3 => decode_boundary_enum(&items[1], &items[2]),
                #[cfg(feature = "pipe")]
                "pipe" if items.len() == 2 => {
                    Ok(BoundaryType::pipe(decode_boundary_node(&items[1])?))
                }
                _ => Err(ArtifactError::InvalidFormat(
                    "invalid boundary type".to_string(),
                )),
            }
        }
        _ => Err(ArtifactError::InvalidFormat(
            "boundary type must be string or vector".to_string(),
        )),
    }
}

fn decode_boundary_record_fields(
    node: &Node,
) -> Result<BTreeMap<String, BoundaryType>, ArtifactError> {
    let NodeKind::Vector(fnodes, _) = &node.kind else {
        return Err(ArtifactError::InvalidFormat(
            "expected record field vector".into(),
        ));
    };
    if fnodes.is_empty() {
        return Err(ArtifactError::InvalidFormat(
            "record boundary type requires at least 1 field".into(),
        ));
    }
    let mut fields = BTreeMap::new();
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
        if fields.insert(k, decode_boundary_node(&pair[1])?).is_some() {
            return Err(ArtifactError::InvalidFormat(
                "duplicate field in record boundary type".into(),
            ));
        }
    }
    Ok(fields)
}

fn decode_boundary_enum(
    name_node: &Node,
    variants_node: &Node,
) -> Result<BoundaryType, ArtifactError> {
    let NodeKind::Str(raw_name) = &name_node.kind else {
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
    let NodeKind::Vector(vnodes, _) = &variants_node.kind else {
        return Err(ArtifactError::InvalidFormat(
            "expected enum variant vector".into(),
        ));
    };
    if vnodes.is_empty() {
        return Err(ArtifactError::InvalidFormat(
            "enum boundary type requires at least 1 variant".into(),
        ));
    }
    let mut variants = BTreeMap::new();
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
        let payload = match pair[1].kind {
            NodeKind::Nil => None,
            _ => {
                let ty = decode_boundary_node(&pair[1])?;
                if ty.contains_open_record() {
                    return Err(ArtifactError::InvalidFormat(
                        "enum variant payload cannot contain open record".into(),
                    ));
                }
                if ty.contains_pipe() {
                    return Err(ArtifactError::InvalidFormat(
                        "enum variant payload cannot contain pipe".into(),
                    ));
                }
                Some(ty)
            }
        };
        if variants.insert(tag, payload).is_some() {
            return Err(ArtifactError::InvalidFormat(
                "duplicate enum variant tag".into(),
            ));
        }
    }
    Ok(BoundaryType::Enum { name, variants })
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
    let NodeKind::Map(pairs, _) = &root.kind else {
        return Err(ArtifactError::InvalidFormat(
            "root must be a map".to_string(),
        ));
    };
    let _ver = decode_int_field(pairs, "version")?;
    decode_str_field(pairs, "expanded")
}

pub(crate) fn fn_from_text(text: &str, limits: SourceLimits) -> Result<CompiledFn, ArtifactError> {
    let root = parse_single_root(text, limits)?;
    let NodeKind::Map(pairs, _) = &root.kind else {
        return Err(ArtifactError::InvalidFormat(
            "root must be a map".to_string(),
        ));
    };
    let ver = decode_int_field(pairs, "version")?;
    if ver != ARTIFACT_VERSION {
        return Err(ArtifactError::UnsupportedVersion(ver));
    }
    let name = decode_str_field(pairs, "name")?;
    let expanded = decode_str_field(pairs, "expanded")?;
    let Some(Node {
        kind: NodeKind::Map(sig_pairs, _),
        ..
    }) = find_field(pairs, "signature")
    else {
        return Err(ArtifactError::InvalidFormat(
            "missing map :signature".to_string(),
        ));
    };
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
    #[cfg(feature = "io")]
    let ret_io = find_field(sig_pairs, "ret_io")
        .and_then(|n| match n.kind {
            NodeKind::Bool(b) => Some(b),
            _ => None,
        })
        .unwrap_or(false);
    let effects = match find_field(sig_pairs, "effects") {
        Some(Node {
            kind: NodeKind::Map(eff_pairs, _),
            ..
        }) => {
            let io = decode_bool_field(eff_pairs, "io")?;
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

    #[cfg(feature = "io")]
    let commands = {
        let mut cmds = Vec::new();
        if let Some(Node {
            kind: NodeKind::Vector(cmd_nodes, _),
            ..
        }) = find_field(pairs, "commands")
        {
            for cn in cmd_nodes {
                cmds.push(decode_cmd_sig(cn, "command")?);
            }
        }
        cmds
    };

    #[cfg(feature = "pipe")]
    let pipe_sources = {
        let mut srcs = Vec::new();
        if let Some(Node {
            kind: NodeKind::Vector(src_nodes, _),
            ..
        }) = find_field(pairs, "pipe_sources")
        {
            for sn in src_nodes {
                srcs.push(decode_cmd_sig(sn, "pipe source")?);
            }
        }
        srcs
    };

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
    verify_chunks(&chunks, entry_chunk)?;

    let program = Program::from_bytecode(
        Arc::from(name.as_str()),
        Arc::new(chunks),
        entry_chunk,
        #[cfg(feature = "io")]
        commands,
        #[cfg(feature = "pipe")]
        pipe_sources,
    );
    let signature = Signature {
        params,
        ret,
        ret_optional,
        #[cfg(feature = "io")]
        ret_io,
        effects,
    };
    Ok(CompiledFn {
        program,
        signature,
        expanded,
    })
}

#[cfg(feature = "io")]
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
    let sig = CommandSig::new(name, params, ret);
    sig.validate(kind).map_err(ArtifactError::InvalidFormat)?;
    Ok(sig)
}

#[cfg(feature = "io")]
fn decode_cmd_type(node: &Node) -> Result<CommandType, ArtifactError> {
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
        "scalar" if items.len() == 2 => Ok(CommandType::Scalar(decode_boundary_node(&items[1])?)),
        "option" if items.len() == 2 => Ok(CommandType::Option(decode_boundary_node(&items[1])?)),
        "list" if items.len() == 2 => Ok(CommandType::list(decode_cmd_type(&items[1])?)),
        "map" if items.len() == 3 => {
            let NodeKind::Str(k) = &items[1].kind else {
                return Err(ArtifactError::InvalidFormat("expected key type".into()));
            };
            let kty = match decode_esc(k)?.as_str() {
                "int" => KeyType::Int,
                "bool" => KeyType::Bool,
                "text" => KeyType::Text,
                other => {
                    return Err(ArtifactError::InvalidFormat(format!(
                        "invalid map key type `{other}`"
                    )))
                }
            };
            Ok(CommandType::map(kty, decode_cmd_type(&items[2])?))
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
            let mut tys = Vec::with_capacity(tnodes.len());
            for tn in tnodes {
                tys.push(decode_cmd_type(tn)?);
            }
            Ok(CommandType::tuple(tys))
        }
        "record" if items.len() == 2 => Ok(CommandType::Record(decode_cmd_record_fields(
            &items[1], false,
        )?)),
        "open_record" if items.len() == 2 => Ok(CommandType::OpenRecord(decode_cmd_record_fields(
            &items[1], true,
        )?)),
        "any" if items.len() == 1 => Ok(CommandType::Any),
        _ => Err(ArtifactError::InvalidFormat(
            "invalid command type".to_string(),
        )),
    }
}

#[cfg(feature = "io")]
fn decode_cmd_record_fields(
    node: &Node,
    allow_empty: bool,
) -> Result<BTreeMap<String, CommandType>, ArtifactError> {
    let NodeKind::Vector(fnodes, _) = &node.kind else {
        return Err(ArtifactError::InvalidFormat(
            "expected record field vector".into(),
        ));
    };
    if !allow_empty && fnodes.is_empty() {
        return Err(ArtifactError::InvalidFormat(
            "record command type requires at least 1 field".into(),
        ));
    }
    let mut fields = BTreeMap::new();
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
        if fields.insert(k, decode_cmd_type(&pair[1])?).is_some() {
            return Err(ArtifactError::InvalidFormat(
                "duplicate field in record command type".into(),
            ));
        }
    }
    Ok(fields)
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
        code.push(decode_op(op_node)?);
    }
    Ok(Chunk {
        params_count,
        locals_count,
        code,
        positions,
        source: None,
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
        Value::List(l) => {
            out.push_str("[\"list\" [");
            for (i, item) in l.as_slice().iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_const_value(out, item);
            }
            out.push_str("]]");
        }
        Value::Tuple(items) => {
            out.push_str("[\"tuple\" [");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_const_value(out, item);
            }
            out.push_str("]]");
        }
        Value::Set(s) => {
            out.push_str("[\"set\" [");
            for (i, key) in s.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_const_value(out, &key.to_value());
            }
            out.push_str("]]");
        }
        Value::Map(m) => {
            out.push_str("[\"map\" [");
            for (i, (k, val)) in m.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_const_value(out, &k.to_value());
                out.push(' ');
                write_const_value(out, val);
            }
            out.push_str("]]");
        }
        Value::Record(r) => {
            out.push_str("[\"record\" [");
            for (i, (k, val)) in r.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_str(out, k);
                out.push(' ');
                write_const_value(out, val);
            }
            out.push_str("]]");
        }
        Value::Variant(variant) => {
            out.push_str("[\"variant\" ");
            write_str(out, &variant.enum_name);
            out.push(' ');
            write_str(out, &variant.tag);
            if let Some(inner) = &variant.payload {
                out.push(' ');
                write_const_value(out, inner);
            }
            out.push(']');
        }
        _ => unreachable!("non-ground value in LoadConst"),
    }
}

fn decode_const_value(node: &Node) -> Result<Value, ArtifactError> {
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
    match (*tag, items.as_slice()) {
        (
            "int",
            [_, Node {
                kind: NodeKind::Int(n),
                ..
            }],
        ) => Ok(Value::Int(*n)),
        (
            "float",
            [_, Node {
                kind: NodeKind::Double(x),
                ..
            }],
        ) => Ok(Value::Float(x.0)),
        (
            "bool",
            [_, Node {
                kind: NodeKind::Bool(b),
                ..
            }],
        ) => Ok(Value::Bool(*b)),
        (
            "char",
            [_, Node {
                kind: NodeKind::Char(c),
                ..
            }],
        ) => Ok(Value::Char(*c)),
        (
            "text",
            [_, Node {
                kind: NodeKind::Str(s),
                ..
            }],
        ) => Ok(Value::Text(Arc::from(decode_esc(s)?))),
        ("unit", [_]) => Ok(Value::Unit),
        ("nil", [_]) => Ok(Value::nil()),
        (
            "list",
            [_, Node {
                kind: NodeKind::Vector(elems, _),
                ..
            }],
        ) => {
            let mut out = Vec::with_capacity(elems.len());
            for elem in elems {
                out.push(decode_const_value(elem)?);
            }
            Ok(Value::list(out))
        }
        (
            "tuple",
            [_, Node {
                kind: NodeKind::Vector(elems, _),
                ..
            }],
        ) => {
            let mut out = Vec::with_capacity(elems.len());
            for elem in elems {
                out.push(decode_const_value(elem)?);
            }
            Ok(Value::tuple(out))
        }
        (
            "set",
            [_, Node {
                kind: NodeKind::Vector(elems, _),
                ..
            }],
        ) => {
            let mut out = imbl::OrdSet::new();
            for elem in elems {
                let key = decode_const_value(elem)?.key().ok_or_else(|| {
                    ArtifactError::InvalidFormat("const set member is not a scalar".to_string())
                })?;
                out.insert(key);
            }
            Ok(Value::Set(out))
        }
        (
            "map",
            [_, Node {
                kind: NodeKind::Vector(elems, _),
                ..
            }],
        ) => {
            if !elems.len().is_multiple_of(2) {
                return Err(ArtifactError::InvalidFormat(
                    "const map entries must be even".to_string(),
                ));
            }
            let mut out = imbl::OrdMap::new();
            for [k_node, v_node] in elems.as_chunks::<2>().0 {
                let key = decode_const_value(k_node)?.key().ok_or_else(|| {
                    ArtifactError::InvalidFormat("const map key is not a scalar".to_string())
                })?;
                let val = decode_const_value(v_node)?;
                out.insert(key, val);
            }
            Ok(Value::Map(out))
        }
        (
            "record",
            [_, Node {
                kind: NodeKind::Vector(elems, _),
                ..
            }],
        ) => {
            if !elems.len().is_multiple_of(2) {
                return Err(ArtifactError::InvalidFormat(
                    "const record entries must be even".to_string(),
                ));
            }
            let mut out = BTreeMap::new();
            for [k_node, v_node] in elems.as_chunks::<2>().0 {
                let NodeKind::Str(k) = &k_node.kind else {
                    return Err(ArtifactError::InvalidFormat(
                        "const record key must be string".to_string(),
                    ));
                };
                let key = Arc::from(decode_esc(k)?);
                let val = decode_const_value(v_node)?;
                out.insert(key, val);
            }
            Ok(Value::Record(Arc::new(out)))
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
                    "const variant enum name and tag must be non-empty".to_string(),
                ));
            }
            Ok(Value::variant(enum_name, tag, None))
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
                    "const variant enum name and tag must be non-empty".to_string(),
                ));
            }
            let payload = decode_const_value(payload_node)?;
            Ok(Value::variant(enum_name, tag, Some(payload)))
        }
        _ => Err(ArtifactError::InvalidFormat(format!(
            "unknown const value tag `{tag}`"
        ))),
    }
}

fn decode_op(node: &Node) -> Result<Op, ArtifactError> {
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
        ) => Ok(Op::LoadText(Arc::from(decode_esc(s)?))),
        ("unit", [_]) => Ok(Op::LoadUnit),
        ("nil", [_]) => Ok(Op::LoadNil),
        ("const", [_, v]) => Ok(Op::LoadConst(decode_const_value(v)?)),
        ("load_local", [_, s]) => Ok(Op::LoadLocal(decode_u16(s)?)),
        ("move_local", [_, s]) => Ok(Op::MoveLocal(decode_u16(s)?)),
        ("store_local", [_, s]) => Ok(Op::StoreLocal(decode_u16(s)?)),
        ("load_global", [_, g]) => Ok(Op::LoadGlobal(decode_u32(g)?)),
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
        #[cfg(feature = "io")]
        (
            "load_command",
            [_, Node {
                kind: NodeKind::Str(s),
                ..
            }],
        ) => Ok(Op::LoadCommand(Arc::from(decode_esc(s)?))),
        #[cfg(feature = "pipe")]
        (
            "load_pipe_source",
            [_, Node {
                kind: NodeKind::Str(s),
                ..
            }],
        ) => Ok(Op::LoadPipeSource(Arc::from(decode_esc(s)?))),
        (
            "closure",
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
            Ok(Op::MakeClosure {
                chunk_id,
                capture_slots,
                move_captures,
            })
        }
        (
            "closure_move",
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
            Ok(Op::MakeClosure {
                chunk_id,
                capture_slots,
                move_captures,
            })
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
            if knodes.is_empty() {
                return Err(ArtifactError::InvalidFormat(
                    "record op requires at least one key".to_string(),
                ));
            }
            let mut keys = Vec::with_capacity(knodes.len());
            for kn in knodes {
                let NodeKind::Str(s) = &kn.kind else {
                    return Err(ArtifactError::InvalidFormat(
                        "record key must be string".to_string(),
                    ));
                };
                keys.push(Arc::from(decode_esc(s)?));
            }
            Ok(Op::MakeRecord(keys))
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
            Ok(Op::MakeVariant {
                enum_name: Arc::from(enum_name),
                tag: Arc::from(tag),
                has_payload: *has_payload,
            })
        }
        (
            "get_field",
            [_, Node {
                kind: NodeKind::Str(s),
                ..
            }],
        ) => Ok(Op::GetField(Arc::from(decode_esc(s)?))),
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
            Ok(Op::SetFields(keys))
        }
        (
            "update_field",
            [_, Node {
                kind: NodeKind::Str(s),
                ..
            }],
        ) => Ok(Op::UpdateField(Arc::from(decode_esc(s)?))),
        ("jfalse", [_, t]) => Ok(Op::JumpIfFalse(decode_u32(t)?)),
        ("jump", [_, t]) => Ok(Op::Jump(decode_u32(t)?)),
        ("match", [_, t, r]) => Ok(Op::TryMatch {
            fail_target: decode_u32(t)?,
            rule: decode_pat_rule(r)?,
        }),
        ("no_match", [_]) => Ok(Op::NoMatch),
        ("fail", [_]) => Ok(Op::Fail),
        ("push_recover", [_, t]) => Ok(Op::PushRecover(decode_u32(t)?)),
        ("pop_recover", [_]) => Ok(Op::PopRecover),
        ("push_finally", [_, t]) => Ok(Op::PushFinally(decode_u32(t)?)),
        ("pop_finally_normal", [_]) => Ok(Op::PopFinallyNormal),
        ("end_finally", [_]) => Ok(Op::EndFinally),
        ("try_option", [_]) => Ok(Op::TryOption),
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
        #[cfg(feature = "io")]
        ("wrap_io_done", [_]) => Ok(Op::WrapIoDone),
        ("ret", [_]) => Ok(Op::Return),
        _ => Err(ArtifactError::InvalidFormat(format!("invalid op `{tag}`"))),
    }
}

fn decode_pat_rule(node: &Node) -> Result<PatRule, ArtifactError> {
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
        ("wild", [_]) => Ok(PatRule::Wild),
        ("var", [_, s]) => Ok(PatRule::Var(decode_u16(s)?)),
        (
            "int",
            [_, Node {
                kind: NodeKind::Int(n),
                ..
            }],
        ) => Ok(PatRule::Int(*n)),
        (
            "bool",
            [_, Node {
                kind: NodeKind::Bool(b),
                ..
            }],
        ) => Ok(PatRule::Bool(*b)),
        (
            "text",
            [_, Node {
                kind: NodeKind::Str(s),
                ..
            }],
        ) => Ok(PatRule::Text(Arc::from(decode_esc(s)?))),
        (
            "char",
            [_, Node {
                kind: NodeKind::Char(c),
                ..
            }],
        ) => Ok(PatRule::Char(*c)),
        ("empty", [_]) => Ok(PatRule::EmptyList),
        ("cons", [_, h, t]) => Ok(PatRule::Cons(
            Box::new(decode_pat_rule(h)?),
            Box::new(decode_pat_rule(t)?),
        )),
        ("unit", [_]) => Ok(PatRule::Unit),
        ("nil", [_]) => Ok(PatRule::Nil),
        ("some", [_, inner]) => Ok(PatRule::Some(Box::new(decode_pat_rule(inner)?))),
        (
            "tuple",
            [_, Node {
                kind: NodeKind::Vector(rnodes, _),
                ..
            }],
        ) => {
            let mut rules = Vec::with_capacity(rnodes.len());
            for rn in rnodes {
                rules.push(decode_pat_rule(rn)?);
            }
            Ok(PatRule::Tuple(rules))
        }
        (
            "record",
            [_, Node {
                kind: NodeKind::Vector(fnodes, _),
                ..
            }],
        ) => {
            let mut fields = Vec::with_capacity(fnodes.len());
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
                fields.push((Arc::from(decode_esc(k)?), decode_pat_rule(rnode)?));
            }
            Ok(PatRule::Record(fields))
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
            Ok(PatRule::Variant {
                enum_name: Arc::from(enum_name),
                tag: Arc::from(tag),
                payload: None,
            })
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
            Ok(PatRule::Variant {
                enum_name: Arc::from(enum_name),
                tag: Arc::from(tag),
                payload: Some(Box::new(decode_pat_rule(payload_node)?)),
            })
        }
        ("type_check", [_, bt_node, inner_node]) => {
            let bt = decode_boundary_node(bt_node)?;
            Ok(PatRule::TypeCheck(
                bt,
                Box::new(decode_pat_rule(inner_node)?),
            ))
        }
        _ => Err(ArtifactError::InvalidFormat(format!(
            "invalid pat rule `{tag}`"
        ))),
    }
}

fn verify_chunks(chunks: &[Chunk], entry_chunk: u32) -> Result<(), ArtifactError> {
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
                Op::LoadGlobal(gid) if *gid >= num_chunks => {
                    return Err(ArtifactError::InvalidFormat(
                        "global chunk id out of bounds".to_string(),
                    ));
                }
                Op::MakeClosure {
                    chunk_id,
                    capture_slots,
                    move_captures,
                } => {
                    if *chunk_id >= num_chunks {
                        return Err(ArtifactError::InvalidFormat(
                            "closure chunk id out of bounds".to_string(),
                        ));
                    }
                    if capture_slots.len() != move_captures.len() {
                        return Err(ArtifactError::InvalidFormat(
                            "closure capture move vector length mismatch".to_string(),
                        ));
                    }
                    if capture_slots.iter().any(|s| *s >= chunk.locals_count) {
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
                    verify_pat_rule(rule, chunk.locals_count)?;
                }
                Op::MakeRecord(keys) if keys.is_empty() => {
                    return Err(ArtifactError::InvalidFormat(
                        "record op requires at least one key".to_string(),
                    ));
                }
                Op::MakeVariant { enum_name, tag, .. }
                    if enum_name.is_empty() || tag.is_empty() =>
                {
                    return Err(ArtifactError::InvalidFormat(
                        "variant op requires non-empty enum name and tag".to_string(),
                    ));
                }
                Op::SetFields(keys) if keys.is_empty() => {
                    return Err(ArtifactError::InvalidFormat(
                        "set_fields op requires at least one key".to_string(),
                    ));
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
            | Op::LoadBuiltin(_)
            | Op::MakeClosure { .. } => {
                height += 1;
            }
            #[cfg(feature = "io")]
            Op::LoadCommand(_) => {
                height += 1;
            }
            #[cfg(feature = "pipe")]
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
            | Op::TailCallBuiltin(_, n) => {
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
            Op::MakeRecord(keys) => {
                let count = keys.len();
                if height < count {
                    return Err(ArtifactError::InvalidFormat(
                        "bytecode stack underflow".to_string(),
                    ));
                }
                height = height - count + 1;
            }
            Op::MakeVariant { has_payload, .. } => {
                if *has_payload {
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
            Op::SetFields(keys) => {
                let need = keys.len() + 1;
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
            #[cfg(feature = "io")]
            Op::WrapIoDone => {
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
            Op::Fail | Op::EndFinally | Op::TryOption => {
                if height < 1 {
                    return Err(ArtifactError::InvalidFormat(
                        "bytecode stack underflow".to_string(),
                    ));
                }
            }
            Op::Jump(_)
            | Op::NoMatch
            | Op::PushRecover(_)
            | Op::PopRecover
            | Op::PushFinally(_) => {}
        }
    }
    Ok(())
}

fn verify_pat_rule(rule: &PatRule, locals_count: u16) -> Result<(), ArtifactError> {
    match rule {
        PatRule::Var(s) if *s >= locals_count => Err(ArtifactError::InvalidFormat(
            "pattern var slot out of bounds".to_string(),
        )),
        PatRule::Cons(h, t) => {
            verify_pat_rule(h, locals_count)?;
            verify_pat_rule(t, locals_count)
        }
        PatRule::Some(inner) => verify_pat_rule(inner, locals_count),
        PatRule::Tuple(rules) => {
            for r in rules {
                verify_pat_rule(r, locals_count)?;
            }
            Ok(())
        }
        PatRule::Record(fields) => {
            for (_, r) in fields {
                verify_pat_rule(r, locals_count)?;
            }
            Ok(())
        }
        PatRule::Variant {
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
                verify_pat_rule(inner, locals_count)?;
            }
            Ok(())
        }
        PatRule::TypeCheck(_, inner) => verify_pat_rule(inner, locals_count),
        _ => Ok(()),
    }
}

#[cfg(feature = "io")]
#[derive(Clone, Copy)]
struct SnapshotDecoder {
    #[cfg(feature = "pipe")]
    max_pipe_operators: usize,
}

#[cfg(feature = "io")]
pub(crate) fn cache_from_text(text: &str, limits: SourceLimits) -> Result<IoCache, ArtifactError> {
    let decoder = SnapshotDecoder {
        #[cfg(feature = "pipe")]
        max_pipe_operators: limits.max_pipe_operators,
    };
    let root = parse_single_root(text, limits)?;
    let NodeKind::Map(pairs, _) = &root.kind else {
        return Err(ArtifactError::InvalidFormat(
            "root must be a map".to_string(),
        ));
    };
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
    #[cfg(feature = "pipe")]
    let pending_pipe = match find_field(spairs, "pending_pipe") {
        Some(pnode) if !matches!(pnode.kind, NodeKind::Nil) => {
            Some(decoder.decode_pipe_terminal(pnode)?)
        }
        _ => None,
    };
    #[cfg(feature = "pipe")]
    let (pending_name, pending_args) = match &pending_pipe {
        Some(term) => {
            let cmd = term.to_journal_command();
            (Arc::from(cmd.name), cmd.args)
        }
        None => decoder.decode_pending_command(spairs)?,
    };
    #[cfg(not(feature = "pipe"))]
    let (pending_name, pending_args) = match find_field(spairs, "pending_pipe") {
        Some(pnode) if !matches!(pnode.kind, NodeKind::Nil) => {
            return Err(ArtifactError::InvalidFormat(
                "snapshot is paused on a pipe terminal; enable the `pipe` feature to restore it"
                    .to_string(),
            ));
        }
        _ => decoder.decode_pending_command(spairs)?,
    };
    let Some(Node {
        kind: NodeKind::Vector(c_nodes, _),
        ..
    }) = find_field(spairs, "conts")
    else {
        return Err(ArtifactError::InvalidFormat(
            "snapshot missing :conts".to_string(),
        ));
    };
    let mut conts = Vec::with_capacity(c_nodes.len());
    for cn in c_nodes {
        conts.push(decoder.decode_cont_frame(cn)?);
    }
    Ok(IoCache {
        snapshot: Some(CachedSnapshot {
            chunks_digest,
            args,
            journal,
            journal_lineage: None,
            conts,
            pending_name,
            pending_args,
            #[cfg(feature = "pipe")]
            pending_pipe,
        }),
    })
}

#[cfg(feature = "io")]
impl SnapshotDecoder {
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

    fn decode_cont_frame(self, node: &Node) -> Result<ContFrame, ArtifactError> {
        let NodeKind::Vector(items, _) = &node.kind else {
            return Err(ArtifactError::InvalidFormat(
                "cont frame must be vector".to_string(),
            ));
        };
        let Some(Node {
            kind: NodeKind::Str(tag),
            ..
        }) = items.first()
        else {
            return Err(ArtifactError::InvalidFormat(
                "cont frame missing tag".to_string(),
            ));
        };
        match (*tag, items.as_slice()) {
            ("then", [_, f]) => Ok(ContFrame::Then(self.decode_func(f)?)),
            ("map", [_, f]) => Ok(ContFrame::Map(self.decode_func(f)?)),
            ("catch", [_, f]) => Ok(ContFrame::Catch(self.decode_func(f)?)),
            (
                "all",
                [_, Node {
                    kind: NodeKind::Vector(dnodes, _),
                    ..
                }, Node {
                    kind: NodeKind::Vector(rnodes, _),
                    ..
                }],
            ) => {
                let mut done = Vec::with_capacity(dnodes.len());
                for dn in dnodes {
                    done.push(self.decode_rt_value(dn)?);
                }
                let mut remaining = Vec::with_capacity(rnodes.len());
                for rn in rnodes {
                    remaining.push(Arc::new(self.decode_io_val(rn)?));
                }
                Ok(ContFrame::All { done, remaining })
            }
            (
                "resume_vm",
                [_, Node {
                    kind: NodeKind::Vector(fnodes, _),
                    ..
                }, Node {
                    kind: NodeKind::Vector(snodes, _),
                    ..
                }, Node {
                    kind: NodeKind::Bool(wrap_done),
                    ..
                }],
            ) => {
                let mut frames = Vec::with_capacity(fnodes.len());
                for fn_node in fnodes {
                    frames.push(self.decode_call_frame(fn_node)?);
                }
                let mut stack = Vec::with_capacity(snodes.len());
                for sn in snodes {
                    stack.push(self.decode_rt_value(sn)?);
                }
                Ok(ContFrame::ResumeVm {
                    frames,
                    stack,
                    wrap_done: *wrap_done,
                })
            }
            _ => Err(ArtifactError::InvalidFormat(
                "invalid cont frame".to_string(),
            )),
        }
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
                    handlers,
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
                Ok(CallFrame::MapLoop {
                    func,
                    items: crate::value::ListVal::new(items),
                    index,
                    out,
                    pos,
                })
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
                Ok(CallFrame::FilterLoop {
                    func,
                    items: crate::value::ListVal::new(items),
                    index,
                    out,
                    pending,
                    pos,
                })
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
                Ok(CallFrame::FoldLoop {
                    func,
                    items: crate::value::ListVal::new(items),
                    index,
                    pos,
                })
            }
            ("update_map", [_, map_node, key_node, pending_node, pos_node]) => {
                let Value::Map(map) = self.decode_rt_value(map_node)? else {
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
                Ok(CallFrame::UpdateMap {
                    map,
                    key,
                    pending,
                    pos,
                })
            }
            (
                "update_record",
                [_, rec_node, Node {
                    kind: NodeKind::Str(field_str),
                    ..
                }, pending_node, pos_node],
            ) => {
                let Value::Record(record) = self.decode_rt_value(rec_node)? else {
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
                Ok(CallFrame::UpdateRecord {
                    record,
                    field,
                    pending,
                    pos,
                })
            }
            _ => Err(ArtifactError::InvalidFormat(
                "invalid call frame".to_string(),
            )),
        }
    }

    fn decode_func(self, node: &Node) -> Result<Func, ArtifactError> {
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
            ) => {
                let chunk_id = decode_u32(cid)?;
                let mut captures = Vec::with_capacity(cnodes.len());
                for cn in cnodes {
                    captures.push(self.decode_rt_value(cn)?);
                }
                Ok(Func(Callable::Closure {
                    chunk_id,
                    captures: Arc::new(captures),
                }))
            }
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
                Ok(Func(Callable::Builtin(b)))
            }
            #[cfg(feature = "io")]
            (
                "command",
                [_, Node {
                    kind: NodeKind::Str(s),
                    ..
                }],
            ) => Ok(Func(Callable::Command(Arc::from(decode_esc(s)?)))),
            #[cfg(feature = "pipe")]
            (
                "pipe_source",
                [_, Node {
                    kind: NodeKind::Str(s),
                    ..
                }],
            ) => Ok(Func(Callable::PipeSource(Arc::from(decode_esc(s)?)))),
            _ => Err(ArtifactError::InvalidFormat("invalid func".to_string())),
        }
    }
}

#[cfg(feature = "io")]
fn decode_usize(node: &Node) -> Result<usize, ArtifactError> {
    let NodeKind::Int(n) = node.kind else {
        return Err(ArtifactError::InvalidFormat(
            "expected usize int".to_string(),
        ));
    };
    usize::try_from(n).map_err(|_| ArtifactError::InvalidFormat("usize out of range".to_string()))
}

#[cfg(feature = "io")]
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

#[cfg(feature = "pipe")]
fn decode_i64(node: &Node) -> Result<i64, ArtifactError> {
    let NodeKind::Int(n) = node.kind else {
        return Err(ArtifactError::InvalidFormat("expected int".to_string()));
    };
    Ok(n)
}

#[cfg(feature = "pipe")]
type ResolveInput<'r> = dyn FnMut(&Node<'_>) -> Result<Arc<PipeVal>, ArtifactError> + 'r;

#[cfg(feature = "pipe")]
fn pipe_refused(msg: String) -> ArtifactError {
    ArtifactError::InvalidFormat(format!("stored pipe refused: {msg}"))
}

#[cfg(feature = "pipe")]
struct ArtifactStageArgReader<'a, 'src> {
    decoder: SnapshotDecoder,
    args: std::slice::Iter<'a, Node<'src>>,
}

#[cfg(feature = "pipe")]
impl<'a, 'src> ArtifactStageArgReader<'a, 'src> {
    fn next_node(&mut self) -> Result<&'a Node<'src>, ArtifactError> {
        self.args
            .next()
            .ok_or_else(|| ArtifactError::InvalidFormat("missing pipe stage argument".to_string()))
    }
}

#[cfg(feature = "pipe")]
impl StageArgReader for ArtifactStageArgReader<'_, '_> {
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

#[cfg(feature = "pipe")]
impl SnapshotDecoder {
    fn decode_top_pipe_val(self, node: &Node) -> Result<PipeVal, ArtifactError> {
        let pipe = self.decode_pipe_val(node)?;
        pipe.check_operator_limit(self.max_pipe_operators)
            .map_err(pipe_refused)?;
        Ok(pipe)
    }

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
        let mut decode_tree_input = |input: &Node| self.decode_pipe_val(input).map(Arc::new);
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

#[cfg(feature = "pipe")]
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

#[cfg(feature = "pipe")]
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

#[cfg(feature = "io")]
impl SnapshotDecoder {
    fn decode_io_val(self, node: &Node) -> Result<IoVal, ArtifactError> {
        let NodeKind::Vector(items, _) = &node.kind else {
            return Err(ArtifactError::InvalidFormat(
                "io_val must be vector".to_string(),
            ));
        };
        let Some(Node {
            kind: NodeKind::Str(tag),
            ..
        }) = items.first()
        else {
            return Err(ArtifactError::InvalidFormat(
                "io_val missing tag".to_string(),
            ));
        };
        match (*tag, items.as_slice()) {
            ("done", [_, v]) => Ok(IoVal::Done(self.decode_rt_value(v)?)),
            (
                "fail",
                [_, Node {
                    kind: NodeKind::Str(s),
                    ..
                }],
            ) => Ok(IoVal::Fail(Arc::from(decode_esc(s)?))),
            (
                "cmd",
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
                Ok(IoVal::Command {
                    name: Arc::from(decode_esc(s)?),
                    args,
                })
            }
            ("then", [_, inner, k]) => Ok(IoVal::Then(
                Arc::new(self.decode_io_val(inner)?),
                self.decode_func(k)?,
            )),
            ("map", [_, inner, f]) => Ok(IoVal::Map(
                Arc::new(self.decode_io_val(inner)?),
                self.decode_func(f)?,
            )),
            ("catch", [_, inner, h]) => Ok(IoVal::Catch(
                Arc::new(self.decode_io_val(inner)?),
                self.decode_func(h)?,
            )),
            (
                "all",
                [_, Node {
                    kind: NodeKind::Vector(inodes, _),
                    ..
                }],
            ) => {
                let mut out = Vec::with_capacity(inodes.len());
                for item in inodes {
                    out.push(Arc::new(self.decode_io_val(item)?));
                }
                Ok(IoVal::All(out))
            }
            #[cfg(feature = "pipe")]
            ("pipe", [_, term]) => Ok(IoVal::Pipe(self.decode_pipe_terminal(term)?)),
            _ => Err(ArtifactError::InvalidFormat("invalid io_val".to_string())),
        }
    }

    fn decode_rt_value(self, node: &Node) -> Result<Value, ArtifactError> {
        match &node.kind {
            NodeKind::Int(n) => Ok(Value::Int(*n)),
            NodeKind::Double(x) => {
                if !x.0.is_finite() {
                    return Err(ArtifactError::InvalidFormat(
                        "float must be finite".to_string(),
                    ));
                }
                Ok(Value::Float(x.0))
            }
            NodeKind::Bool(b) => Ok(Value::Bool(*b)),
            NodeKind::Str(s) => Ok(Value::Text(Arc::from(decode_esc(s)?))),
            NodeKind::Char(c) => Ok(Value::Char(*c)),
            NodeKind::Symbol("unit") => Ok(Value::Unit),
            NodeKind::Nil => Ok(Value::nil()),
            NodeKind::List(children, _) => match children.as_slice() {
                [head, inner] if matches!(head.kind, NodeKind::Symbol("some")) => {
                    Ok(Value::some(self.decode_rt_value(inner)?))
                }
                [head, inner] if matches!(head.kind, NodeKind::Symbol("func")) => {
                    Ok(Value::Func(self.decode_func(inner)?))
                }
                #[cfg(feature = "io")]
                [head, inner] if matches!(head.kind, NodeKind::Symbol("io")) => Ok(Value::Io(
                    crate::value::Io(Arc::new(self.decode_io_val(inner)?)),
                )),
                #[cfg(feature = "pipe")]
                [head, inner] if matches!(head.kind, NodeKind::Symbol("pipe")) => Ok(Value::Pipe(
                    Pipe(Arc::new(self.decode_top_pipe_val(inner)?)),
                )),
                [head, items @ ..] if matches!(head.kind, NodeKind::Symbol("tuple")) => {
                    let items = decode_tuple_items(items)
                        .map_err(|e| ArtifactError::InvalidFormat(e.to_string()))?;
                    let mut vals = Vec::with_capacity(items.len());
                    for item in items {
                        vals.push(self.decode_rt_value(item)?);
                    }
                    Ok(Value::tuple(vals))
                }
                [head, items @ ..] if matches!(head.kind, NodeKind::Symbol("variant")) => {
                    let (enum_name, tag, payload_node) = decode_variant_parts(items)
                        .map_err(|e| ArtifactError::InvalidFormat(e.to_string()))?;
                    let payload = match payload_node {
                        Some(node) => Some(self.decode_rt_value(node)?),
                        None => None,
                    };
                    Ok(Value::variant(enum_name, tag, payload))
                }
                _ => Err(ArtifactError::InvalidFormat(
                    "unsupported list form in value".to_string(),
                )),
            },
            NodeKind::Vector(items, _) => {
                let mut vals = Vec::with_capacity(items.len());
                for item in items {
                    vals.push(self.decode_rt_value(item)?);
                }
                Ok(Value::list(vals))
            }
            NodeKind::Map(pairs, _) => {
                if pairs.is_empty() {
                    return Ok(Value::Map(imbl::OrdMap::new()));
                }
                let first_is_record_key = decode_record_key(&pairs[0].0).is_some();
                if first_is_record_key {
                    let mut rec = BTreeMap::new();
                    for (k, v) in pairs {
                        let Some(field) = decode_record_key(k) else {
                            return Err(ArtifactError::InvalidFormat(
                                "mixed record and map keys".to_string(),
                            ));
                        };
                        if rec
                            .insert(Arc::from(field.as_str()), self.decode_rt_value(v)?)
                            .is_some()
                        {
                            return Err(ArtifactError::InvalidFormat(format!(
                                "duplicate record key :{field}"
                            )));
                        }
                    }
                    return Ok(Value::Record(Arc::new(rec)));
                }
                let mut map = imbl::OrdMap::new();
                for (k, v) in pairs {
                    if decode_record_key(k).is_some() {
                        return Err(ArtifactError::InvalidFormat(
                            "mixed record and map keys".to_string(),
                        ));
                    }
                    let key = self.decode_rt_value(k)?.key().ok_or_else(|| {
                        ArtifactError::InvalidFormat("invalid map key".to_string())
                    })?;
                    map.insert(key, self.decode_rt_value(v)?);
                }
                Ok(Value::Map(map))
            }
            NodeKind::Set(items, _) => {
                let mut set = imbl::OrdSet::new();
                for item in items {
                    let key = self.decode_rt_value(item)?.key().ok_or_else(|| {
                        ArtifactError::InvalidFormat("invalid set key".to_string())
                    })?;
                    set.insert(key);
                }
                Ok(Value::Set(set))
            }
            _ => Err(ArtifactError::InvalidFormat(
                "unsupported value in artifact".to_string(),
            )),
        }
    }
}

#[cfg(test)]
mod record_artifact_tests {
    use super::*;

    fn chunk_with(params_count: u16, locals_count: u16, code: Vec<Op>) -> Chunk {
        Chunk {
            params_count,
            locals_count,
            positions: vec![Pos::default(); code.len()],
            code,
            source: None,
        }
    }

    #[test]
    fn given_chunk_with_record_ops_and_pat_rule_when_round_tripped_through_artifact_text_then_chunks_match(
    ) {
        let chunk = chunk_with(
            0,
            1,
            vec![
                Op::LoadText(Arc::from("ada")),
                Op::LoadInt(30),
                Op::MakeRecord(vec![Arc::from("name"), Arc::from("age")]),
                Op::LoadInt(31),
                Op::SetFields(vec![Arc::from("age")]),
                Op::LoadGlobal(1),
                Op::UpdateField(Arc::from("age")),
                Op::TryMatch {
                    rule: PatRule::Record(vec![
                        (Arc::from("age"), PatRule::Var(0)),
                        (Arc::from("name"), PatRule::Text(Arc::from("ada"))),
                    ]),
                    fail_target: 10,
                },
                Op::LoadLocal(0),
                Op::Return,
                Op::NoMatch,
            ],
        );
        let helper = chunk_with(
            1,
            1,
            vec![Op::LoadLocal(0), Op::GetField(Arc::from("age")), Op::Return],
        );
        let program = Program::from_bytecode(
            Arc::from("rec_test"),
            Arc::new(vec![chunk.clone(), helper.clone()]),
            0,
            #[cfg(feature = "io")]
            Vec::new(),
            #[cfg(feature = "pipe")]
            Vec::new(),
        );
        let compiled = CompiledFn {
            program,
            signature: Signature {
                params: vec![],
                ret: BoundaryType::Int,
                ret_optional: false,
                #[cfg(feature = "io")]
                ret_io: false,
                effects: Effects::default(),
            },
            expanded: "(fn [] 0)".to_string(),
        };

        let text = fn_to_text(&compiled);
        let decoded = fn_from_text(&text, SourceLimits::default()).expect("decode artifact");
        assert_eq!(decoded.program.chunks.as_ref(), &[chunk, helper]);
    }

    #[test]
    fn given_chunk_with_underflowing_record_ops_when_verified_then_rejected() {
        let bad_make = chunk_with(
            0,
            0,
            vec![
                Op::LoadInt(1),
                Op::MakeRecord(vec![Arc::from("a"), Arc::from("b")]),
                Op::Return,
            ],
        );
        assert!(verify_chunk_stack(&bad_make).is_err());

        let bad_get = chunk_with(0, 0, vec![Op::GetField(Arc::from("a")), Op::Return]);
        assert!(verify_chunk_stack(&bad_get).is_err());

        let bad_set = chunk_with(
            0,
            0,
            vec![
                Op::LoadInt(1),
                Op::SetFields(vec![Arc::from("a")]),
                Op::Return,
            ],
        );
        assert!(verify_chunk_stack(&bad_set).is_err());

        let bad_update = chunk_with(
            0,
            0,
            vec![Op::LoadInt(1), Op::UpdateField(Arc::from("a")), Op::Return],
        );
        assert!(verify_chunk_stack(&bad_update).is_err());
    }

    #[test]
    fn given_chunk_with_out_of_bounds_record_pat_slot_when_verified_then_rejected() {
        let bad_pat = chunk_with(
            0,
            1,
            vec![
                Op::LoadInt(1),
                Op::MakeRecord(vec![Arc::from("a")]),
                Op::TryMatch {
                    rule: PatRule::Record(vec![(Arc::from("a"), PatRule::Var(1))]),
                    fail_target: 3,
                },
                Op::NoMatch,
            ],
        );
        assert!(verify_chunks(&[bad_pat], 0).is_err());
    }

    #[test]
    fn given_chunk_with_variant_ops_and_pat_rules_when_round_tripped_through_artifact_text_then_chunks_match(
    ) {
        let chunk = chunk_with(
            0,
            2,
            vec![
                Op::MakeVariant {
                    enum_name: Arc::from("Event"),
                    tag: Arc::from("Pending"),
                    has_payload: false,
                },
                Op::TryMatch {
                    rule: PatRule::Variant {
                        enum_name: Arc::from("Event"),
                        tag: Arc::from("Pending"),
                        payload: None,
                    },
                    fail_target: 8,
                },
                Op::LoadText(Arc::from("ada@example.test")),
                Op::MakeRecord(vec![Arc::from("email")]),
                Op::MakeVariant {
                    enum_name: Arc::from("Event"),
                    tag: Arc::from("Signup"),
                    has_payload: true,
                },
                Op::TryMatch {
                    rule: PatRule::Variant {
                        enum_name: Arc::from("Event"),
                        tag: Arc::from("Signup"),
                        payload: Some(Box::new(PatRule::Record(vec![(
                            Arc::from("email"),
                            PatRule::Var(1),
                        )]))),
                    },
                    fail_target: 8,
                },
                Op::LoadLocal(1),
                Op::Return,
                Op::NoMatch,
            ],
        );
        let program = Program::from_bytecode(
            Arc::from("variant_test"),
            Arc::new(vec![chunk.clone()]),
            0,
            #[cfg(feature = "io")]
            Vec::new(),
            #[cfg(feature = "pipe")]
            Vec::new(),
        );
        let compiled = CompiledFn {
            program,
            signature: Signature {
                params: vec![],
                ret: BoundaryType::Text,
                ret_optional: false,
                #[cfg(feature = "io")]
                ret_io: false,
                effects: Effects::default(),
            },
            expanded: "(fn [] \"ok\")".to_string(),
        };

        let text = fn_to_text(&compiled);
        let decoded = fn_from_text(&text, SourceLimits::default()).expect("decode artifact");
        assert_eq!(decoded.program.chunks.as_ref(), &[chunk]);
    }

    #[test]
    fn given_chunk_with_variant_stack_and_slot_errors_when_verified_then_rejected() {
        let valid_unit = chunk_with(
            0,
            0,
            vec![
                Op::MakeVariant {
                    enum_name: Arc::from("Event"),
                    tag: Arc::from("Pending"),
                    has_payload: false,
                },
                Op::Return,
            ],
        );
        assert!(verify_chunk_stack(&valid_unit).is_ok());

        let underflow_payload = chunk_with(
            0,
            0,
            vec![
                Op::MakeVariant {
                    enum_name: Arc::from("Event"),
                    tag: Arc::from("Signup"),
                    has_payload: true,
                },
                Op::Return,
            ],
        );
        assert!(verify_chunk_stack(&underflow_payload).is_err());

        let empty_names_op = chunk_with(
            0,
            0,
            vec![
                Op::MakeVariant {
                    enum_name: Arc::from(""),
                    tag: Arc::from("Pending"),
                    has_payload: false,
                },
                Op::Return,
            ],
        );
        assert!(verify_chunks(&[empty_names_op], 0).is_err());

        let bad_pat_slot = chunk_with(
            0,
            1,
            vec![
                Op::LoadInt(1),
                Op::MakeVariant {
                    enum_name: Arc::from("Event"),
                    tag: Arc::from("Id"),
                    has_payload: true,
                },
                Op::TryMatch {
                    rule: PatRule::Variant {
                        enum_name: Arc::from("Event"),
                        tag: Arc::from("Id"),
                        payload: Some(Box::new(PatRule::Var(1))),
                    },
                    fail_target: 3,
                },
                Op::NoMatch,
            ],
        );
        assert!(verify_chunks(&[bad_pat_slot], 0).is_err());

        let empty_names_pat = chunk_with(
            0,
            1,
            vec![
                Op::MakeVariant {
                    enum_name: Arc::from("Event"),
                    tag: Arc::from("Pending"),
                    has_payload: false,
                },
                Op::TryMatch {
                    rule: PatRule::Variant {
                        enum_name: Arc::from("Event"),
                        tag: Arc::from(""),
                        payload: None,
                    },
                    fail_target: 2,
                },
                Op::NoMatch,
            ],
        );
        assert!(verify_chunks(&[empty_names_pat], 0).is_err());
    }

    #[cfg(feature = "io")]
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
                conts: vec![ContFrame::ResumeVm {
                    frames: vec![CallFrame::UpdateRecord {
                        record: Arc::clone(&rec),
                        field: Arc::from("age"),
                        pending: Some((
                            Value::Func(Func(Callable::Builtin(Builtin::Add))),
                            Value::Int(30),
                        )),
                        pos: Pos { line: 3, col: 5 },
                    }],
                    stack: vec![Value::Record(Arc::clone(&rec)), empty_map.clone()],
                    wrap_done: false,
                }],
                pending_name: Arc::from("bump"),
                pending_args: vec![Value::Record(Arc::clone(&rec))],
                #[cfg(feature = "pipe")]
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
            &snap.conts[0],
            ContFrame::ResumeVm { frames, stack, wrap_done: false }
            if matches!(
                &frames[0],
                CallFrame::UpdateRecord { record, field, pending: Some((_, Value::Int(30))), pos }
                if record == &rec && field.as_ref() == "age" && *pos == Pos { line: 3, col: 5 }
            ) && stack == &[Value::Record(Arc::clone(&rec)), empty_map]
        ));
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
        let chunk = chunk_with(1, 1, vec![Op::LoadConst(const_val.clone()), Op::Return]);
        let program = Program::from_bytecode(
            Arc::from("emit_event"),
            Arc::new(vec![chunk]),
            0,
            #[cfg(feature = "io")]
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
            #[cfg(feature = "pipe")]
            vec![],
        );
        let func = CompiledFn {
            program,
            signature: Signature {
                params: vec![event_ty.clone()],
                ret: event_ty.clone(),
                ret_optional: false,
                #[cfg(feature = "io")]
                ret_io: false,
                effects: Effects::default(),
            },
            expanded: "(fn [x] x)".to_string(),
        };

        let text = fn_to_text(&func);
        assert!(text.contains(r#"["enum" "Event""#));
        assert!(text.contains(r#"["variant" "Event" "Signup""#));

        let decoded = fn_from_text(&text, SourceLimits::default()).expect("decode enum artifact");
        assert_eq!(decoded.signature, func.signature);
        assert_eq!(
            decoded.program.chunks[0].code,
            vec![Op::LoadConst(const_val), Op::Return]
        );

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

    #[cfg(feature = "io")]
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
                conts: vec![ContFrame::ResumeVm {
                    frames: vec![],
                    stack: vec![pending.clone(), signup.clone()],
                    wrap_done: false,
                }],
                pending_name: Arc::from("next"),
                pending_args: vec![signup.clone()],
                #[cfg(feature = "pipe")]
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
        assert!(matches!(
            &snap.conts[0],
            ContFrame::ResumeVm { stack, .. } if stack == &[pending, signup]
        ));
    }
}
