use crate::ast::Pos;
use crate::builtins::Builtin;
use crate::bytecode::{Chunk, Op, PatRule};
use crate::edn_codec::{
    check_text_limits, find_field, is_eof_blank, unescape_str, write_char, write_float, write_str,
};
#[cfg(feature = "io")]
use crate::edn_codec::{decode_tuple_items, write_key, write_tuple};
#[cfg(feature = "io")]
use crate::eval::CallFrame;
use crate::eval::Program;
#[cfg(feature = "io")]
use crate::io::{CachedSnapshot, CommandSig, CommandType, ContFrame, IoCache, Journal, KeyType};
use crate::signature::{BoundaryType, Signature};
use crate::syntax::SourceLimits;
#[cfg(feature = "io")]
use crate::value::{Callable, Func, IoVal, Value};
#[cfg(feature = "pipe")]
use crate::value::{Pipe, PipeHead, PipeNode, PipeStage, PipeTerminal, PipeVal};
use crate::CompiledFn;
use clojure_reader::parse::{parse, Node, NodeKind, SourceReader};
#[cfg(feature = "io")]
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

const ARTIFACT_VERSION: i64 = 1;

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
    out.push_str("{:version 1 :name ");
    write_str(&mut out, f.name());
    out.push_str(" :expanded ");
    write_str(&mut out, f.expanded());
    out.push_str(" :signature {:params [");
    for (i, p) in f.signature.params.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        write_str(&mut out, p.name());
    }
    out.push_str("] :ret ");
    write_str(&mut out, f.signature.ret.name());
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
            write_str(out, b.name());
            out.push(']');
        }
        CommandType::Option(b) => {
            out.push_str("[\"option\" ");
            write_str(out, b.name());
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
    }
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
        Op::LoadNil => out.push_str("[\"nil\"]"),
        Op::LoadLocal(s) => {
            out.push_str("[\"load_local\" ");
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
        } => {
            out.push_str("[\"closure\" ");
            out.push_str(&chunk_id.to_string());
            out.push_str(" [");
            for (i, s) in capture_slots.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                out.push_str(&s.to_string());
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
    }
}

#[cfg(feature = "io")]
pub(crate) fn cache_to_text(cache: &IoCache) -> String {
    let mut out = String::new();
    out.push_str("{:version 1 :snapshot ");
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
fn write_call_frame(out: &mut String, frame: &CallFrame) {
    match frame {
        CallFrame::Bytecode {
            chunk_id,
            pc,
            locals,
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
            for (i, v) in items.iter().enumerate() {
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
            for (i, v) in items.iter().enumerate() {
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
            for (i, v) in items.iter().enumerate() {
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
            write_rt_value(out, &Value::Map(Arc::clone(map)));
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
    write_pipe_stage_args(out, stage);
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
fn write_pipe_stage_args(out: &mut String, stage: &PipeStage) {
    match stage {
        PipeStage::Map(f)
        | PipeStage::Filter(f)
        | PipeStage::FilterMap(f)
        | PipeStage::FlatMap(f)
        | PipeStage::TakeWhile(f)
        | PipeStage::EvalMap(f) => {
            out.push(' ');
            write_func(out, f);
        }
        PipeStage::Scan { init, step } => {
            out.push(' ');
            write_rt_value(out, init);
            out.push(' ');
            write_func(out, step);
        }
        PipeStage::Take(n)
        | PipeStage::Drop(n)
        | PipeStage::Chunks(n)
        | PipeStage::Throttle { ms: n }
        | PipeStage::Debounce { ms: n }
        | PipeStage::Timeout { ms: n }
        | PipeStage::DelayBy { ms: n } => {
            out.push(' ');
            out.push_str(&n.to_string());
        }
        PipeStage::Enumerate => {}
        PipeStage::ChunksTimeout { size, timeout_ms } => {
            out.push(' ');
            out.push_str(&size.to_string());
            out.push(' ');
            out.push_str(&timeout_ms.to_string());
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
        Value::Option(None) => out.push_str("nil"),
        Value::Option(Some(inner)) => {
            out.push_str("(some ");
            write_rt_value(out, inner);
            out.push(')');
        }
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

fn decode_boundary(name: &str) -> Result<BoundaryType, ArtifactError> {
    match name {
        "int" => Ok(BoundaryType::Int),
        "float" => Ok(BoundaryType::Float),
        "bool" => Ok(BoundaryType::Bool),
        "text" => Ok(BoundaryType::Text),
        other => Err(ArtifactError::InvalidFormat(format!(
            "unknown boundary type `{other}`"
        ))),
    }
}

/// Extracts the macro-free `:expanded` klisp source from a serialized
/// [`CompiledFn`] artifact regardless of its `:version` number.
///
/// Hosts can call this when [`CompiledFn::from_artifact_text`] returns
/// [`ArtifactError::UnsupportedVersion`] after a `klisp` upgrade and
/// re-declare the function from the returned source string.
pub fn artifact_expanded_text(text: &str) -> Result<String, ArtifactError> {
    artifact_expanded_text_with(text, SourceLimits::default())
}

/// Extracts the macro-free `:expanded` klisp source from a serialized
/// [`CompiledFn`] artifact under custom [`SourceLimits`], regardless of its
/// `:version` number.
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
        let NodeKind::Str(s) = &pn.kind else {
            return Err(ArtifactError::InvalidFormat(
                "signature param must be string".to_string(),
            ));
        };
        params.push(decode_boundary(&decode_esc(s)?)?);
    }
    let ret = decode_boundary(&decode_str_field(sig_pairs, "ret")?)?;
    let ret_optional = decode_bool_field(sig_pairs, "ret_optional")?;
    #[cfg(feature = "io")]
    let ret_io = find_field(sig_pairs, "ret_io")
        .and_then(|n| match n.kind {
            NodeKind::Bool(b) => Some(b),
            _ => None,
        })
        .unwrap_or(false);

    #[cfg(feature = "io")]
    let commands = {
        let mut cmds = Vec::new();
        if let Some(Node {
            kind: NodeKind::Vector(cmd_nodes, _),
            ..
        }) = find_field(pairs, "commands")
        {
            for cn in cmd_nodes {
                cmds.push(decode_cmd_sig(cn)?);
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
                srcs.push(decode_cmd_sig(sn)?);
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
    };
    Ok(CompiledFn {
        program,
        signature,
        expanded,
    })
}

#[cfg(feature = "io")]
fn decode_cmd_sig(node: &Node) -> Result<CommandSig, ArtifactError> {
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
    Ok(CommandSig::new(name, params, ret))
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
        "scalar" if items.len() == 2 => {
            let NodeKind::Str(b) = &items[1].kind else {
                return Err(ArtifactError::InvalidFormat("expected scalar name".into()));
            };
            Ok(CommandType::Scalar(decode_boundary(&decode_esc(b)?)?))
        }
        "option" if items.len() == 2 => {
            let NodeKind::Str(b) = &items[1].kind else {
                return Err(ArtifactError::InvalidFormat("expected option name".into()));
            };
            Ok(CommandType::Option(decode_boundary(&decode_esc(b)?)?))
        }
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
        _ => Err(ArtifactError::InvalidFormat(
            "invalid command type".to_string(),
        )),
    }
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
        ("nil", [_]) => Ok(Op::LoadNil),
        ("load_local", [_, s]) => Ok(Op::LoadLocal(decode_u16(s)?)),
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
            Ok(Op::MakeClosure {
                chunk_id,
                capture_slots,
            })
        }
        ("list", [_, n]) => Ok(Op::MakeList(decode_u16(n)?)),
        ("tuple", [_, n]) => Ok(Op::MakeTuple(decode_u16(n)?)),
        ("set", [_, n]) => Ok(Op::MakeSet(decode_u16(n)?)),
        ("map", [_, n]) => Ok(Op::MakeMap(decode_u16(n)?)),
        ("jfalse", [_, t]) => Ok(Op::JumpIfFalse(decode_u32(t)?)),
        ("jump", [_, t]) => Ok(Op::Jump(decode_u32(t)?)),
        ("match", [_, t, r]) => Ok(Op::TryMatch {
            fail_target: decode_u32(t)?,
            rule: decode_pat_rule(r)?,
        }),
        ("no_match", [_]) => Ok(Op::NoMatch),
        ("call", [_, n]) => Ok(Op::Call(decode_u16(n)?)),
        ("tail_call", [_, n]) => Ok(Op::TailCall(decode_u16(n)?)),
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
                Op::LoadLocal(s) | Op::StoreLocal(s) if *s >= chunk.locals_count => {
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
                } => {
                    if *chunk_id >= num_chunks {
                        return Err(ArtifactError::InvalidFormat(
                            "closure chunk id out of bounds".to_string(),
                        ));
                    }
                    if capture_slots.iter().any(|s| *s >= chunk.locals_count) {
                        return Err(ArtifactError::InvalidFormat(
                            "closure capture slot out of bounds".to_string(),
                        ));
                    }
                }
                Op::Jump(t) | Op::JumpIfFalse(t) if *t >= code_len => {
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
            | Op::LoadNil
            | Op::LoadLocal(_)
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
            Op::MakeList(n) | Op::MakeTuple(n) | Op::MakeSet(n) => {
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
            Op::Jump(_) | Op::NoMatch => {}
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
    if ver != ARTIFACT_VERSION {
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
                }],
            ) => {
                let chunk_id = decode_u32(cid_node)?;
                let pc = decode_usize(pc_node)?;
                let mut locals = Vec::with_capacity(lnodes.len());
                for ln in lnodes {
                    locals.push(self.decode_rt_value(ln)?);
                }
                Ok(CallFrame::Bytecode {
                    chunk_id,
                    pc,
                    locals,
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
                    items,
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
                    items,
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
                    items,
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
        match (tag, args) {
            ("map", [f]) => Ok(PipeStage::Map(self.decode_func(f)?)),
            ("filter", [f]) => Ok(PipeStage::Filter(self.decode_func(f)?)),
            ("filter_map", [f]) => Ok(PipeStage::FilterMap(self.decode_func(f)?)),
            ("flat_map", [f]) => Ok(PipeStage::FlatMap(self.decode_func(f)?)),
            ("scan", [init, step]) => Ok(PipeStage::Scan {
                init: self.decode_rt_value(init)?,
                step: self.decode_func(step)?,
            }),
            ("take", [n]) => Ok(PipeStage::Take(decode_i64(n)?)),
            ("drop", [n]) => Ok(PipeStage::Drop(decode_i64(n)?)),
            ("take_while", [f]) => Ok(PipeStage::TakeWhile(self.decode_func(f)?)),
            ("chunks", [n]) => Ok(PipeStage::Chunks(decode_i64(n)?)),
            ("enumerate", []) => Ok(PipeStage::Enumerate),
            ("eval_map", [f]) => Ok(PipeStage::EvalMap(self.decode_func(f)?)),
            ("chunks_timeout", [size, timeout_ms]) => Ok(PipeStage::ChunksTimeout {
                size: decode_i64(size)?,
                timeout_ms: decode_i64(timeout_ms)?,
            }),
            ("throttle", [ms]) => Ok(PipeStage::Throttle {
                ms: decode_i64(ms)?,
            }),
            ("debounce", [ms]) => Ok(PipeStage::Debounce {
                ms: decode_i64(ms)?,
            }),
            ("timeout", [ms]) => Ok(PipeStage::Timeout {
                ms: decode_i64(ms)?,
            }),
            ("delay_by", [ms]) => Ok(PipeStage::DelayBy {
                ms: decode_i64(ms)?,
            }),
            _ => Err(ArtifactError::InvalidFormat("invalid pipe_val".to_string())),
        }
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
                let mut map = BTreeMap::new();
                for (k, v) in pairs {
                    let key = self.decode_rt_value(k)?.key().ok_or_else(|| {
                        ArtifactError::InvalidFormat("invalid map key".to_string())
                    })?;
                    map.insert(key, self.decode_rt_value(v)?);
                }
                Ok(Value::Map(Arc::new(map)))
            }
            NodeKind::Set(items, _) => {
                let mut set = BTreeSet::new();
                for item in items {
                    let key = self.decode_rt_value(item)?.key().ok_or_else(|| {
                        ArtifactError::InvalidFormat("invalid set key".to_string())
                    })?;
                    set.insert(key);
                }
                Ok(Value::Set(Arc::new(set)))
            }
            _ => Err(ArtifactError::InvalidFormat(
                "unsupported value in artifact".to_string(),
            )),
        }
    }
}
