use crate::bytecode::{Chunk, ChunkSet, Op};
use crate::decode::{DynSchema, HostDynCodec};
use crate::eval::Program;
use crate::host_pure::HostPureFn;
use crate::io::CommandSig;
use crate::{CompiledFn, OpaqueTypeSpec, Signature, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

/// Error returned when linking one or more compiled functions against their
/// external dependencies.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LinkError {
    /// The resolver returned `Ok(None)` for a required extern symbol.
    MissingExtern { caller: String, extern_name: String },
    /// The resolver returned `Err(message)` while looking up an extern symbol.
    Resolver {
        caller: String,
        extern_name: String,
        message: String,
    },
    /// A cycle was detected in the transitive extern dependency graph.
    Cycle { path: Vec<String> },
    /// A resolved unit's signature does not match the signature the caller was
    /// compiled against.
    SignatureMismatch {
        caller: String,
        extern_name: String,
        expected: Box<Signature>,
        found: Box<Signature>,
    },
    /// Two linked units register conflicting host capability specifications
    /// under the same name.
    CapabilityConflict { kind: &'static str, name: String },
    /// The same root name was added to a [`Linker`] more than once.
    DuplicateRoot { name: String },
    /// Merging tables exceeded bytecode index limits or encountered an
    /// out-of-range table index.
    LimitExceeded { message: String },
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingExtern {
                caller,
                extern_name,
            } => write!(f, "missing extern `{extern_name}` required by `{caller}`"),
            Self::Resolver {
                caller,
                extern_name,
                message,
            } => write!(
                f,
                "failed to resolve extern `{extern_name}` required by `{caller}`: {message}"
            ),
            Self::Cycle { path } => write!(f, "cyclic extern dependency: {}", path.join(" -> ")),
            Self::SignatureMismatch {
                caller,
                extern_name,
                expected,
                found,
            } => write!(
                f,
                "signature mismatch for extern `{extern_name}` required by `{caller}`: expected {expected}, found {found}"
            ),
            Self::CapabilityConflict { kind, name } => {
                write!(f, "conflicting {kind} specification for `{name}`")
            }
            Self::DuplicateRoot { name } => write!(f, "duplicate linker root `{name}`"),
            Self::LimitExceeded { message } => write!(f, "link limit exceeded: {message}"),
        }
    }
}

impl std::error::Error for LinkError {}

/// Multi-entry linker that resolves transitive `:externs` across one or more
/// root functions and merges all unique units into a single shared
/// [`LinkedBundle`].
#[derive(Debug, Default)]
pub struct Linker {
    roots: Vec<(String, Arc<CompiledFn>)>,
    root_names: BTreeSet<String>,
}

impl Linker {
    /// Creates an empty [`Linker`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a named root function to be linked into the resulting bundle.
    pub fn add(
        &mut self,
        name: impl Into<String>,
        unit: Arc<CompiledFn>,
    ) -> Result<&mut Self, LinkError> {
        let name = name.into();
        if !self.root_names.insert(name.clone()) {
            return Err(LinkError::DuplicateRoot { name });
        }
        self.roots.push((name, unit));
        Ok(self)
    }

    /// Resolves all transitive `:externs` via `resolver`, validates signatures
    /// and capability tables, rebases bytecode indices, and returns a
    /// [`LinkedBundle`] sharing one `Arc<ChunkSet>`.
    pub fn link<F>(self, resolver: F) -> Result<LinkedBundle, LinkError>
    where
        F: FnMut(&str) -> Result<Option<Arc<CompiledFn>>, String>,
    {
        let graph = resolve_graph(&self.roots, resolver)?;
        let (tables, layouts) = merge_tables(&graph.units)?;
        let merged_chunks = build_merged_chunks(&graph, &layouts)?;
        let shared = SharedProgramTables {
            commands: Arc::new(tables.commands),
            specialized_commands: Arc::new(tables.specialized_commands),
            pipe_sources: Arc::new(tables.pipe_sources),
            host_pure_fns: Arc::new(tables.host_pure_fns),
            host_pure_handlers: Arc::new(tables.host_pure_handlers),
            opaque_types: Arc::new(tables.opaque_types),
            dyn_schemas: Arc::new(tables.dyn_schemas),
            opaque_codecs: Arc::new(tables.opaque_codecs),
            opaque_codec_handlers: Arc::new(tables.opaque_codec_handlers),
            empty_externs: Arc::new(Vec::new()),
            chunks: Arc::new(ChunkSet::new(merged_chunks)),
        };

        let merged_multiple = graph.units.len() > 1;
        let any_externs = graph
            .units
            .iter()
            .any(|(_, u)| !u.program.externs.is_empty());
        let mut root_order = Vec::with_capacity(self.roots.len());
        let mut entries = BTreeMap::new();
        for (idx, (root_name, unit)) in self.roots.into_iter().enumerate() {
            let entry_chunk = layouts[idx].entry_chunk;
            let linked_from_externs = unit.linked_from_externs || any_externs || merged_multiple;
            root_order.push(root_name.clone());
            entries.insert(
                root_name.clone(),
                BundleEntry {
                    name: Arc::from(root_name.as_str()),
                    entry_chunk,
                    signature: unit.signature.clone(),
                    expanded: unit.expanded.clone(),
                    artifact_expanded: unit.artifact_expanded.clone(),
                    meta: clone_meta(&unit.meta),
                    linked_from_externs,
                },
            );
        }

        Ok(LinkedBundle {
            shared,
            root_order,
            entries,
        })
    }
}

struct SharedProgramTables {
    commands: Arc<Vec<CommandSig>>,
    specialized_commands: Arc<Vec<String>>,
    pipe_sources: Arc<Vec<CommandSig>>,
    host_pure_fns: Arc<Vec<CommandSig>>,
    host_pure_handlers: Arc<Vec<Arc<dyn HostPureFn>>>,
    opaque_types: Arc<Vec<OpaqueTypeSpec>>,
    dyn_schemas: Arc<Vec<DynSchema>>,
    opaque_codecs: Arc<Vec<String>>,
    opaque_codec_handlers: Arc<Vec<Arc<dyn HostDynCodec>>>,
    empty_externs: Arc<Vec<(String, Signature)>>,
    chunks: Arc<ChunkSet>,
}

impl fmt::Debug for SharedProgramTables {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedProgramTables")
            .field("chunks_len", &self.chunks.len())
            .field("commands_len", &self.commands.len())
            .field("host_pure_fns_len", &self.host_pure_fns.len())
            .finish()
    }
}

#[derive(Debug)]
struct BundleEntry {
    name: Arc<str>,
    entry_chunk: u32,
    signature: Signature,
    expanded: String,
    artifact_expanded: Option<Arc<str>>,
    meta: BTreeMap<String, Value>,
    linked_from_externs: bool,
}

/// A set of linked root functions sharing one deduplicated `Arc<ChunkSet>` and
/// merged host capability tables.
#[derive(Debug)]
pub struct LinkedBundle {
    shared: SharedProgramTables,
    root_order: Vec<String>,
    entries: BTreeMap<String, BundleEntry>,
}

impl LinkedBundle {
    /// Returns a lightweight [`CompiledFn`] handle for `name`, sharing this
    /// bundle's merged `Arc<ChunkSet>` and capability tables.
    pub fn get(&self, name: &str) -> Option<CompiledFn> {
        let entry = self.entries.get(name)?;
        let program = Program {
            name: Arc::clone(&entry.name),
            commands: Arc::clone(&self.shared.commands),
            specialized_commands: Arc::clone(&self.shared.specialized_commands),
            pipe_sources: Arc::clone(&self.shared.pipe_sources),
            host_pure_fns: Arc::clone(&self.shared.host_pure_fns),
            host_pure_handlers: Arc::clone(&self.shared.host_pure_handlers),
            opaque_types: Arc::clone(&self.shared.opaque_types),
            dyn_schemas: Arc::clone(&self.shared.dyn_schemas),
            opaque_codecs: Arc::clone(&self.shared.opaque_codecs),
            opaque_codec_handlers: Arc::clone(&self.shared.opaque_codec_handlers),
            externs: Arc::clone(&self.shared.empty_externs),
            chunks: Arc::clone(&self.shared.chunks),
            chunks_digest: AtomicI64::new(-1),
            entry_chunk: entry.entry_chunk,
        };
        Some(CompiledFn {
            program,
            signature: entry.signature.clone(),
            expanded: entry.expanded.clone(),
            artifact_expanded: entry.artifact_expanded.clone(),
            meta: clone_meta(&entry.meta),
            linked_from_externs: entry.linked_from_externs,
        })
    }

    /// Returns the root function names in the order they were added to the
    /// [`Linker`].
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.root_order.iter().map(String::as_str)
    }

    /// Returns the number of root functions in this bundle.
    pub fn len(&self) -> usize {
        self.root_order.len()
    }

    /// Returns `true` when this bundle contains no root functions.
    pub fn is_empty(&self) -> bool {
        self.root_order.is_empty()
    }
}

impl CompiledFn {
    pub(crate) fn shallow_clone(&self) -> Self {
        let program = Program {
            name: Arc::clone(&self.program.name),
            commands: Arc::clone(&self.program.commands),
            specialized_commands: Arc::clone(&self.program.specialized_commands),
            pipe_sources: Arc::clone(&self.program.pipe_sources),
            host_pure_fns: Arc::clone(&self.program.host_pure_fns),
            host_pure_handlers: Arc::clone(&self.program.host_pure_handlers),
            opaque_types: Arc::clone(&self.program.opaque_types),
            dyn_schemas: Arc::clone(&self.program.dyn_schemas),
            opaque_codecs: Arc::clone(&self.program.opaque_codecs),
            opaque_codec_handlers: Arc::clone(&self.program.opaque_codec_handlers),
            externs: Arc::clone(&self.program.externs),
            chunks: Arc::clone(&self.program.chunks),
            chunks_digest: AtomicI64::new(self.program.chunks_digest.load(Ordering::Relaxed)),
            entry_chunk: self.program.entry_chunk,
        };
        CompiledFn {
            program,
            signature: self.signature.clone(),
            expanded: self.expanded.clone(),
            artifact_expanded: self.artifact_expanded.clone(),
            meta: clone_meta(&self.meta),
            linked_from_externs: self.linked_from_externs,
        }
    }

    /// Links this function against its transitive `:externs` dependencies using
    /// `resolver`, returning a ready-to-run [`CompiledFn`].
    pub fn link<F>(&self, resolver: F) -> Result<CompiledFn, LinkError>
    where
        F: FnMut(&str) -> Result<Option<Arc<CompiledFn>>, String>,
    {
        let root_name = self.name().to_string();
        let mut linker = Linker::new();
        linker.add(root_name.clone(), Arc::new(self.shallow_clone()))?;
        let bundle = linker.link(resolver)?;
        Ok(bundle.get(&root_name).expect("root added to linker"))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VisitState {
    Visiting,
    Done,
}

struct ResolvedGraph {
    units: Vec<(String, Arc<CompiledFn>)>,
    index_by_name: BTreeMap<String, usize>,
}

fn resolve_graph<F>(
    roots: &[(String, Arc<CompiledFn>)],
    mut resolver: F,
) -> Result<ResolvedGraph, LinkError>
where
    F: FnMut(&str) -> Result<Option<Arc<CompiledFn>>, String>,
{
    let mut graph = ResolvedGraph {
        units: Vec::with_capacity(roots.len()),
        index_by_name: BTreeMap::new(),
    };
    for (name, unit) in roots {
        let idx = graph.units.len();
        graph.index_by_name.insert(name.clone(), idx);
        graph.units.push((name.clone(), Arc::clone(unit)));
    }

    let mut state: BTreeMap<String, VisitState> = BTreeMap::new();
    let mut path: Vec<String> = Vec::new();
    for root_idx in 0..roots.len() {
        let root_name = graph.units[root_idx].0.clone();
        if state.get(&root_name) == Some(&VisitState::Done) {
            continue;
        }
        visit_unit(root_idx, &mut graph, &mut state, &mut path, &mut resolver)?;
    }

    Ok(graph)
}

fn clone_meta(meta: &BTreeMap<String, Value>) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for (k, v) in meta {
        out.insert(k.clone(), v.clone());
    }
    out
}

fn visit_unit<F>(
    start_idx: usize,
    graph: &mut ResolvedGraph,
    state: &mut BTreeMap<String, VisitState>,
    path: &mut Vec<String>,
    resolver: &mut F,
) -> Result<(), LinkError>
where
    F: FnMut(&str) -> Result<Option<Arc<CompiledFn>>, String>,
{
    let start_name = graph.units[start_idx].0.clone();
    state.insert(start_name.clone(), VisitState::Visiting);
    path.push(start_name);
    let mut frames: Vec<(usize, usize)> = vec![(start_idx, 0)];

    while let Some((unit_idx, next_ext)) = frames.last_mut() {
        let cur_idx = *unit_idx;
        let ext_pos = *next_ext;
        let ext_len = graph.units[cur_idx].1.program.externs.len();
        if ext_pos >= ext_len {
            frames.pop();
            let done_name = graph.units[cur_idx].0.clone();
            path.pop();
            state.insert(done_name, VisitState::Done);
            continue;
        }
        *next_ext += 1;

        let caller_name = graph.units[cur_idx].0.clone();
        let (ext_name, expected_sig) = graph.units[cur_idx].1.program.externs[ext_pos].clone();

        if state.get(&ext_name) == Some(&VisitState::Visiting) {
            let start = path.iter().position(|n| n == &ext_name).unwrap_or(0);
            let mut cycle = path[start..].to_vec();
            cycle.push(ext_name);
            return Err(LinkError::Cycle { path: cycle });
        }

        let target_idx = if let Some(&idx) = graph.index_by_name.get(&ext_name) {
            idx
        } else {
            let resolved = resolver(&ext_name).map_err(|message| LinkError::Resolver {
                caller: caller_name.clone(),
                extern_name: ext_name.clone(),
                message,
            })?;
            let Some(dep_unit) = resolved else {
                return Err(LinkError::MissingExtern {
                    caller: caller_name,
                    extern_name: ext_name,
                });
            };
            let idx = graph.units.len();
            graph.index_by_name.insert(ext_name.clone(), idx);
            graph.units.push((ext_name.clone(), dep_unit));
            idx
        };

        let found_sig = graph.units[target_idx].1.signature();
        if found_sig != &expected_sig {
            return Err(LinkError::SignatureMismatch {
                caller: caller_name,
                extern_name: ext_name,
                expected: Box::new(expected_sig),
                found: Box::new(found_sig.clone()),
            });
        }

        if state.get(&ext_name) != Some(&VisitState::Done) {
            state.insert(ext_name.clone(), VisitState::Visiting);
            path.push(ext_name);
            frames.push((target_idx, 0));
        }
    }

    Ok(())
}

struct MergedTables {
    commands: Vec<CommandSig>,
    specialized_commands: Vec<String>,
    pipe_sources: Vec<CommandSig>,
    host_pure_fns: Vec<CommandSig>,
    host_pure_handlers: Vec<Arc<dyn HostPureFn>>,
    opaque_types: Vec<OpaqueTypeSpec>,
    dyn_schemas: Vec<DynSchema>,
    opaque_codecs: Vec<String>,
    opaque_codec_handlers: Vec<Arc<dyn HostDynCodec>>,
}

struct UnitLayout {
    chunk_base: u32,
    entry_chunk: u32,
    dyn_base: u32,
    host_pure_remap: Vec<u16>,
}

fn merge_tables(
    units: &[(String, Arc<CompiledFn>)],
) -> Result<(MergedTables, Vec<UnitLayout>), LinkError> {
    let mut commands = Vec::new();
    let mut command_idx = BTreeMap::new();
    let mut specialized_commands = Vec::new();
    let mut specialized_seen = BTreeSet::new();
    let mut pipe_sources = Vec::new();
    let mut pipe_source_idx = BTreeMap::new();
    let mut host_pure_fns = Vec::new();
    let mut host_pure_handlers = Vec::new();
    let mut host_pure_idx = BTreeMap::new();
    let mut opaque_types = Vec::new();
    let mut opaque_type_idx = BTreeMap::new();
    let mut dyn_schemas = Vec::new();
    let mut opaque_codecs = Vec::new();
    let mut opaque_codec_handlers = Vec::new();
    let mut opaque_codec_seen = BTreeSet::new();

    let mut total_chunks: usize = 0;
    let mut layouts = Vec::with_capacity(units.len());

    for (_, unit) in units {
        let prog = &unit.program;

        let chunk_base = u32::try_from(total_chunks).map_err(|_| LinkError::LimitExceeded {
            message: "merged chunk count exceeds u32::MAX".to_string(),
        })?;
        let unit_chunks_len = prog.chunks.len();
        if (prog.entry_chunk as usize) >= unit_chunks_len {
            return Err(LinkError::LimitExceeded {
                message: format!(
                    "unit `{}` entry_chunk {} out of bounds (chunks: {})",
                    prog.name, prog.entry_chunk, unit_chunks_len
                ),
            });
        }
        let entry_chunk = checked_add_u32(chunk_base, prog.entry_chunk, "entry_chunk")?;
        total_chunks =
            total_chunks
                .checked_add(unit_chunks_len)
                .ok_or_else(|| LinkError::LimitExceeded {
                    message: "merged chunk count overflow".to_string(),
                })?;
        if u32::try_from(total_chunks).is_err() {
            return Err(LinkError::LimitExceeded {
                message: "merged chunk count exceeds u32::MAX".to_string(),
            });
        }

        let dyn_base = u32::try_from(dyn_schemas.len()).map_err(|_| LinkError::LimitExceeded {
            message: "merged dyn_schemas count exceeds u32::MAX".to_string(),
        })?;
        dyn_schemas.extend(prog.dyn_schemas.iter().cloned());
        if u32::try_from(dyn_schemas.len()).is_err() {
            return Err(LinkError::LimitExceeded {
                message: "merged dyn_schemas count exceeds u32::MAX".to_string(),
            });
        }

        merge_command_sigs("command", &prog.commands, &mut commands, &mut command_idx)?;
        merge_specialized_commands(
            &prog.specialized_commands,
            &mut specialized_commands,
            &mut specialized_seen,
        );
        merge_command_sigs(
            "pipe_source",
            &prog.pipe_sources,
            &mut pipe_sources,
            &mut pipe_source_idx,
        )?;
        let host_pure_remap = merge_host_pure_fns(
            &prog.host_pure_fns,
            &prog.host_pure_handlers,
            &mut host_pure_fns,
            &mut host_pure_handlers,
            &mut host_pure_idx,
        )?;
        merge_opaque_types(&prog.opaque_types, &mut opaque_types, &mut opaque_type_idx)?;
        merge_opaque_codecs(
            &prog.opaque_codecs,
            &prog.opaque_codec_handlers,
            &mut opaque_codecs,
            &mut opaque_codec_handlers,
            &mut opaque_codec_seen,
        )?;

        layouts.push(UnitLayout {
            chunk_base,
            entry_chunk,
            dyn_base,
            host_pure_remap,
        });
    }

    Ok((
        MergedTables {
            commands,
            specialized_commands,
            pipe_sources,
            host_pure_fns,
            host_pure_handlers,
            opaque_types,
            dyn_schemas,
            opaque_codecs,
            opaque_codec_handlers,
        },
        layouts,
    ))
}

fn merge_command_sigs(
    kind: &'static str,
    incoming: &[CommandSig],
    merged: &mut Vec<CommandSig>,
    by_name: &mut BTreeMap<String, usize>,
) -> Result<(), LinkError> {
    for sig in incoming {
        if let Some(&idx) = by_name.get(&sig.name) {
            if &merged[idx] != sig {
                return Err(LinkError::CapabilityConflict {
                    kind,
                    name: sig.name.clone(),
                });
            }
        } else {
            let idx = merged.len();
            by_name.insert(sig.name.clone(), idx);
            merged.push(sig.clone());
        }
    }
    Ok(())
}

fn merge_specialized_commands(
    incoming: &[String],
    merged: &mut Vec<String>,
    seen: &mut BTreeSet<String>,
) {
    for name in incoming {
        if seen.insert(name.clone()) {
            merged.push(name.clone());
        }
    }
}

fn merge_host_pure_fns(
    incoming_sigs: &[CommandSig],
    incoming_handlers: &[Arc<dyn HostPureFn>],
    merged_sigs: &mut Vec<CommandSig>,
    merged_handlers: &mut Vec<Arc<dyn HostPureFn>>,
    by_name: &mut BTreeMap<String, u16>,
) -> Result<Vec<u16>, LinkError> {
    if incoming_sigs.len() != incoming_handlers.len() {
        return Err(LinkError::LimitExceeded {
            message: "host_pure_fns and host_pure_handlers length mismatch".to_string(),
        });
    }
    let mut remap = Vec::with_capacity(incoming_sigs.len());
    for (sig, handler) in incoming_sigs.iter().zip(incoming_handlers.iter()) {
        if let Some(&idx) = by_name.get(&sig.name) {
            if &merged_sigs[idx as usize] != sig {
                return Err(LinkError::CapabilityConflict {
                    kind: "host_pure_fn",
                    name: sig.name.clone(),
                });
            }
            remap.push(idx);
        } else {
            let idx = u16::try_from(merged_sigs.len()).map_err(|_| LinkError::LimitExceeded {
                message: "merged host_pure_fns count exceeds u16::MAX".to_string(),
            })?;
            by_name.insert(sig.name.clone(), idx);
            merged_sigs.push(sig.clone());
            merged_handlers.push(Arc::clone(handler));
            remap.push(idx);
        }
    }
    Ok(remap)
}

fn merge_opaque_types(
    incoming: &[OpaqueTypeSpec],
    merged: &mut Vec<OpaqueTypeSpec>,
    by_name: &mut BTreeMap<String, usize>,
) -> Result<(), LinkError> {
    for spec in incoming {
        if let Some(&idx) = by_name.get(&spec.name) {
            if &merged[idx] != spec {
                return Err(LinkError::CapabilityConflict {
                    kind: "opaque_type",
                    name: spec.name.clone(),
                });
            }
        } else {
            let idx = merged.len();
            by_name.insert(spec.name.clone(), idx);
            merged.push(spec.clone());
        }
    }
    Ok(())
}

fn merge_opaque_codecs(
    incoming_names: &[String],
    incoming_handlers: &[Arc<dyn HostDynCodec>],
    merged_names: &mut Vec<String>,
    merged_handlers: &mut Vec<Arc<dyn HostDynCodec>>,
    seen: &mut BTreeSet<String>,
) -> Result<(), LinkError> {
    if incoming_names.len() != incoming_handlers.len() {
        return Err(LinkError::LimitExceeded {
            message: "opaque_codecs and opaque_codec_handlers length mismatch".to_string(),
        });
    }
    for (name, handler) in incoming_names.iter().zip(incoming_handlers.iter()) {
        if seen.insert(name.clone()) {
            merged_names.push(name.clone());
            merged_handlers.push(Arc::clone(handler));
        }
    }
    Ok(())
}

fn build_merged_chunks(
    graph: &ResolvedGraph,
    layouts: &[UnitLayout],
) -> Result<Vec<Chunk>, LinkError> {
    let total_chunks: usize = graph
        .units
        .iter()
        .map(|(_, u)| u.program.chunks.len())
        .sum();
    let mut merged = Vec::with_capacity(total_chunks);

    for (unit_idx, (unit_name, unit)) in graph.units.iter().enumerate() {
        let layout = &layouts[unit_idx];
        let mut extern_targets = Vec::with_capacity(unit.program.externs.len());
        for (ext_name, _) in unit.program.externs.iter() {
            let &target_idx =
                graph
                    .index_by_name
                    .get(ext_name)
                    .ok_or_else(|| LinkError::MissingExtern {
                        caller: unit_name.clone(),
                        extern_name: ext_name.clone(),
                    })?;
            extern_targets.push(layouts[target_idx].entry_chunk);
        }
        let unit_source: Arc<str> = Arc::from(unit_name.as_str());
        for chunk in unit.program.chunks.iter() {
            merged.push(rebase_chunk(chunk, &unit_source, layout, &extern_targets)?);
        }
    }

    Ok(merged)
}

fn rebase_chunk(
    chunk: &Chunk,
    unit_source: &Arc<str>,
    layout: &UnitLayout,
    extern_targets: &[u32],
) -> Result<Chunk, LinkError> {
    let mut out = chunk.clone();
    if out.source.is_none() {
        out.source = Some(Arc::clone(unit_source));
    }
    for desc in &mut out.pools.closures {
        desc.chunk_id = checked_add_u32(layout.chunk_base, desc.chunk_id, "closure chunk_id")?;
    }
    for op in &mut out.code {
        match op {
            Op::LoadGlobal(g) | Op::CallGlobal(g, _) | Op::TailCallGlobal(g, _) => {
                *g = checked_add_u32(layout.chunk_base, *g, "LoadGlobal")?;
            }
            Op::LoadExtern(idx) => {
                let target =
                    *extern_targets
                        .get(*idx as usize)
                        .ok_or_else(|| LinkError::LimitExceeded {
                            message: format!("LoadExtern index {idx} out of bounds"),
                        })?;
                *op = Op::LoadGlobal(target);
            }
            Op::Decode(idx) => {
                *idx = checked_add_u32(layout.dyn_base, *idx, "Decode")?;
            }
            Op::Encode(idx) => {
                *idx = checked_add_u32(layout.dyn_base, *idx, "Encode")?;
            }
            Op::CallHostPure(idx, _) | Op::TailCallHostPure(idx, _) => {
                let remapped = *layout.host_pure_remap.get(*idx as usize).ok_or_else(|| {
                    LinkError::LimitExceeded {
                        message: format!("host_pure_fn index {idx} out of bounds"),
                    }
                })?;
                *idx = remapped;
            }
            _ => {}
        }
    }
    Ok(out)
}

fn checked_add_u32(base: u32, offset: u32, label: &str) -> Result<u32, LinkError> {
    base.checked_add(offset)
        .ok_or_else(|| LinkError::LimitExceeded {
            message: format!("{label} index overflow ({base} + {offset})"),
        })
}
