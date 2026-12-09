//! Full, non-incremental show compile (Control thread in M0, 01 §7): stage → graphs → mixer →
//! output plan → state plan → [`ShowSwap`].
//!
//! The compile never fails on content problems (spine principle 3): a graph that does not
//! compile renders black, a broken device is dropped from the output plan, and every problem
//! becomes a [`Diagnostic`] in [`CompiledShow::diagnostics`]. The only error is an internal
//! panic inside a subsystem compiler, which is caught (`catch_unwind` around the compile job,
//! 01 §19.4) and reported as [`CompileError::Panicked`]; the previous show keeps playing.

use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use lux_core::Diagnostic;
use lux_core::id::{ClipId, GraphId, InsertId, NodeId, TrackId};
use lux_core::time::Epoch;
use lux_graph::caps::BackendKind;
use lux_graph::compile::{CompileCx, CompiledInstance, GraphCompiler};
use lux_graph::fusion::FusionMode;
use lux_graph::state::{StateInit, StateKey, plan_states_with};
use lux_graph::{GraphInstanceId, GraphOwner, GraphProgram, NodeRegistry, StateObj};
use lux_ic::IcDb;
use lux_mixer::{
    DefaultScopes, InstanceLookup, MixerCompileCx, MixerRt, StageScopesProvider, compile_mixer_with,
};
use lux_model::{DirtyClass, DirtySet, Document, ParamPath, ParamTableBuilder};
use lux_output::{EncodedBuffers, OutputPlanner, PlanCx, PlannerStats, resolve_layout};
use lux_render::GraphRuntime;
use lux_render::gpu::{GpuContext, PipelineCache, StageGpu};
use lux_stage::gpu::StageUploadPlan;
use lux_stage::{StageCompiler, export_layout};

use crate::compiler::graph_cache::{
    CachedGraph, GraphCache, GraphCacheKey, ReusableCompile, ReuseStats,
};
use crate::compiler::graveyard::Graveyard;
use crate::compiler::shader_fallback::{ProbeMemo, ShaderLastGood};
use crate::gpu_show::{
    GpuBuildCx, GpuInstance, GpuRemap, GpuShow, GpuStatePool, Latency, Probe, codes as gpu_codes,
};
use crate::node_tap::{NodeTapRequest, TapInstance, TapPlan};
use crate::show::{CompiledShow, ProgramInstance, ShowSwap};
use crate::workers::{JobHandle, WorkerPool};

/// Diagnostic codes raised by the engine's compile orchestration (01 §21 namespace).
pub mod codes {
    /// A clip references a graph that is not in the project (the clip renders black), or an
    /// insert does (the insert passes its input through).
    pub const GRAPH_MISSING: &str = "E01-GRAPH-MISSING";
    /// A subsystem compiler panicked while compiling one graph; the track renders black.
    pub const GRAPH_COMPILE_PANIC: &str = "E01-GRAPH-PANIC";
    /// The graph param prefix could not be formed (invalid ids); the track renders black.
    pub const PARAM_PREFIX: &str = "E01-PARAM-PREFIX";
    /// The render rate is not usable; the default rate is used instead.
    pub const RENDER_RATE: &str = "W01-RENDER-RATE";
    /// A GPU-only node (a WGSL shader node) is in a CPU show: it renders black (spec F25;
    /// one per instance, targeted at the node).
    pub const GPU_ONLY_IN_CPU_SHOW: &str = "W0503";
}

/// Lowest and highest render rates accepted by the engine (Hz).
pub const RENDER_HZ_RANGE: (f32, f32) = (1.0, 1000.0);

/// Fallback render rate when the configured one is unusable.
pub const DEFAULT_RENDER_HZ: f32 = 60.0;

/// Pipelines unused by this many compiles are dropped from the cache (02 §6.14).
const PIPELINE_KEEP_EPOCHS: u32 = 8;

/// Compile failure (internal errors only; content problems are diagnostics).
#[derive(Debug, thiserror::Error)]
pub enum CompileError {
    /// A subsystem compiler panicked; the message is the panic payload if it was a string.
    #[error("internal error: the show compiler panicked: {0}")]
    Panicked(String),
    /// The job observed its cooperative cancel flag (superseded or over `cancel_after`).
    #[error("compile cancelled")]
    Cancelled,
}

/// Compile inputs and the mirror of the last published epoch that outlive one compile.
///
/// Every successful [`ShowCompiler::compile`] result **must be published** (pushed through
/// the swap ring): the compiler computes the next epoch's state carry and slot carry against
/// it.
#[derive(Debug)]
pub struct ShowCompiler {
    registry: Arc<NodeRegistry>,
    /// Per-graph compile reuse (02 §6.15).
    cache: GraphCache,
    /// Worker fan-out for graph compiles (02 §6.16).
    workers: WorkerPool,
    /// Compile job counter (cache eviction generation).
    generation: u64,
    /// Reuse counters of the last compile.
    reuse: ReuseStats,
    /// Open `node_tap` previews (01-10); each instance's tap set is part of its cache key.
    node_taps: Vec<NodeTapRequest>,
    /// The `node_tap` set `prev` was compiled with: a geometry swap reuses `prev`'s instances
    /// and tap bindings, so it is only taken while the set is unchanged.
    prev_taps: Vec<NodeTapRequest>,
    /// Fusion mode for every graph (02 §6.11).
    fusion: FusionMode,
    ics: IcDb,
    stage: StageCompiler,
    /// Per-device incremental output planner (04 §10.7): unchanged controllers are reused.
    output: OutputPlanner,
    /// Grace pool for revives (01 §7.6); `None` in offline renders and tests.
    graveyard: Option<Graveyard>,
    prev: Option<Arc<CompiledShow>>,
    prev_state_keys: Box<[StateKey]>,
    /// Nodes whose state the next compile rebuilds fresh (02 §8.6 panic recovery).
    force_fresh: HashSet<(GraphInstanceId, NodeId)>,
    /// Epoch below which no new epoch is assigned (survives [`Self::reset`]).
    epoch_floor: Epoch,
    /// `(arena bytes, devices)` of the frame-bus buffers currently in circulation.
    encoded_capacity: Option<(usize, usize)>,
    /// Diagnostics of the last full compile that are not stage diagnostics (graphs, mixer,
    /// output plan, render rate): a geometry swap keeps them and replaces the stage's.
    other_diagnostics: Arc<[Diagnostic]>,
    /// GPU backend (`None`: every epoch renders on the CPU).
    gpu: Option<GpuCompile>,
    /// Download latency of GPU epochs (kept across a device loss, so a re-created device
    /// compiles with the same policy, [`Self::set_gpu_device`]).
    latency: Latency,
    /// Last version of each shader node that built on the GPU (02 §10.4): a newer version
    /// the device rejects is replaced by it in the compiled program while the document keeps
    /// the new one ([`crate::compiler::shader_fallback`]).
    shader_last_good: ShaderLastGood,
    /// [`crate::gpu_show::probe`] results by instance cache key (dropped on device change).
    probe_memo: ProbeMemo,
    /// Track scope resolution (05-9; [`DefaultScopes`] unless replaced by the stage, M1e).
    scopes: Arc<dyn StageScopesProvider>,
    /// `color.gpu_threshold` of GPU epochs (04 §5.10).
    color_threshold: u32,
}

/// Name of the structural node param that asks the stage for extra buffer coordinates (02
/// §15.3): a `BufferStyle` presenting every emitter of the node's domain in that style.
pub const BUFFER_STYLE_OVERRIDE: &str = "buffer_style_override";

/// The stage requests of `doc`'s graph programs (03 §9.1, §17.2 step 5): one per-emitter
/// buffer set for every distinct `buffer_style_override` value. A `null` (or absent) value
/// asks for nothing; a value that is not a `BufferStyle` is left to the graph compiler's
/// param validation and asks for nothing here.
#[must_use]
pub fn stage_requests(doc: &Document) -> lux_stage::StageRequests {
    let mut requests = lux_stage::StageRequests::new();
    for graph in doc.graphs.values() {
        for node in graph.nodes.values() {
            let Some(v) = node
                .params
                .iter()
                .find(|(k, _)| k.0.as_str() == BUFFER_STYLE_OVERRIDE)
                .map(|(_, v)| &v.0)
            else {
                continue;
            };
            if v.is_null() {
                continue;
            }
            if let Ok(style) = serde_json::from_value::<lux_stage::doc::BufferStyle>(v.clone()) {
                requests.request_buffer(lux_stage::BufferRequest {
                    target: lux_stage::RequestTarget::EachEmitter,
                    style,
                });
            }
        }
    }
    requests
}

/// True if `dirty` allows the geometry fast path (03 K6, §8.3; 01 §7 STAGE row): only
/// positions changed (`StageDirtyDetail::is_geometry_only`), nothing outside the stage is
/// structurally dirty, and no controller's plan must be rebuilt. Value-only updates may ride
/// along (they never compile).
#[must_use]
pub fn is_geometry_only(dirty: &DirtySet) -> bool {
    let structural = dirty.classes.difference(DirtyClass::VALUE_ONLY);
    structural == DirtyClass::STAGE
        && dirty.stage.is_geometry_only()
        && dirty.graphs.is_empty()
        && dirty.controllers.is_empty()
        && dirty.arrangement.is_empty()
}

/// Compile-side state of the GPU backend (01 §8.4): device, pipeline cache and the carried
/// per-pixel kernel state.
#[derive(Debug)]
struct GpuCompile {
    ctx: Arc<GpuContext>,
    pipelines: Arc<PipelineCache>,
    states: GpuStatePool,
    latency: Latency,
    /// Resident stage buffers (bind group 1, M1e StageGpu): updated in place for a
    /// geometry-only edit, re-uploaded for a topology edit.
    stage: StageGpu,
}

impl ShowCompiler {
    /// New compiler with the given node registry and IC database.
    #[must_use]
    pub fn new(registry: NodeRegistry, ics: IcDb) -> Self {
        Self {
            registry: Arc::new(registry),
            cache: GraphCache::default(),
            workers: WorkerPool::for_compile(),
            generation: 0,
            reuse: ReuseStats::default(),
            node_taps: Vec::new(),
            prev_taps: Vec::new(),
            fusion: FusionMode::On,
            ics,
            stage: StageCompiler::new(),
            output: OutputPlanner::new(),
            graveyard: None,
            prev: None,
            prev_state_keys: Box::default(),
            force_fresh: HashSet::new(),
            epoch_floor: Epoch::BOOT,
            encoded_capacity: None,
            other_diagnostics: Arc::from(Vec::new()),
            gpu: None,
            latency: Latency::Pipelined,
            shader_last_good: ShaderLastGood::default(),
            probe_memo: ProbeMemo::default(),
            scopes: Arc::new(DefaultScopes),
            color_threshold: crate::gpu_color::DEFAULT_GPU_THRESHOLD,
        }
    }

    /// Sets `color.gpu_threshold` (04 §5.10) for subsequent compiles: GPU epochs whose output
    /// plan encodes more pixels than `pixels` encode on the GPU; the others, and every CPU
    /// epoch, run the CPU colour pass. `u32::MAX` keeps the CPU colour pass everywhere.
    pub fn set_color_gpu_threshold(&mut self, pixels: u32) {
        self.color_threshold = pixels;
    }

    /// The current `color.gpu_threshold`.
    #[must_use]
    pub fn color_gpu_threshold(&self) -> u32 {
        self.color_threshold
    }

    /// Replaces the track-scope resolver of subsequent compiles (05-9: stage canvases plug in
    /// here; [`DefaultScopes`] resolves stage selections with a spatial feather).
    pub fn set_scopes(&mut self, scopes: Arc<dyn StageScopesProvider>) {
        self.scopes = scopes;
    }

    /// Selects the backend of subsequent compiles: `Some(device)` renders on the GPU (with
    /// per-instance CPU fallback, see [`crate::gpu_show`]), `None` on the CPU. Switching the
    /// device drops the pipeline cache and the carried GPU state (a device-loss recompile
    /// starts the CPU from its own state store, 01 §8.4).
    pub fn set_gpu(&mut self, ctx: Option<Arc<GpuContext>>, latency: Latency) {
        if ctx.is_some() {
            // Kept across a loss (`ctx: None`) for the re-created device (`set_gpu_device`).
            self.latency = latency;
        }
        match (ctx, self.gpu.as_mut()) {
            (Some(ctx), Some(g)) if Arc::ptr_eq(&ctx, &g.ctx) => g.latency = latency,
            (Some(ctx), _) => {
                // Probe results belong to a device; last good versions are only candidates
                // and are probed again on the new device before they are used.
                self.probe_memo.clear();
                self.gpu = Some(GpuCompile {
                    stage: StageGpu::new(Arc::clone(&ctx)),
                    ctx,
                    pipelines: Arc::new(PipelineCache::new()),
                    states: GpuStatePool::default(),
                    latency,
                });
            }
            (None, _) => {
                self.probe_memo.clear();
                self.gpu = None;
            }
        }
    }

    /// Switches subsequent compiles to `ctx` with the latency of the last [`Self::set_gpu`]
    /// (a device re-created after a loss, 01 §8.4; Compiler thread). The next compile builds
    /// the whole show for the new device; shaders marked suspect stay left out.
    pub fn set_gpu_device(&mut self, ctx: Arc<GpuContext>) {
        self.set_gpu(Some(ctx), self.latency);
    }

    /// The last good shader node versions (02 §10.4; tests and diagnostics).
    #[must_use]
    pub fn shader_last_good(&self) -> &ShaderLastGood {
        &self.shader_last_good
    }

    /// Backend the next compile targets.
    #[must_use]
    pub fn backend(&self) -> BackendKind {
        if self.gpu.as_ref().is_some_and(|g| !g.ctx.is_lost()) {
            BackendKind::Gpu
        } else {
            BackendKind::Cpu
        }
    }

    /// The GPU device of the backend, if any.
    #[must_use]
    pub fn gpu_context(&self) -> Option<&Arc<GpuContext>> {
        self.gpu.as_ref().map(|g| &g.ctx)
    }

    /// Builds the GPU half of `show` when the GPU backend is active; on failure the epoch
    /// renders on the CPU and a [`gpu_codes::GPU_BUILD`] warning says why.
    fn build_gpu(
        &mut self,
        show: &mut CompiledShow,
        remap: Option<&GpuRemap>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Option<Box<GpuShow>> {
        let g = self.gpu.as_mut()?;
        if g.ctx.is_lost() {
            diagnostics.push(
                Diagnostic::warning(
                    gpu_codes::GPU_BUILD,
                    "the GPU device is lost; this epoch renders on the CPU",
                )
                .with_epoch(show.epoch),
            );
            return None;
        }
        // Bind group 1: bring the resident stage buffers to this table (geometry in place,
        // topology as a new set; the previous set stays alive with the running epoch's bind
        // groups and is retired through `GpuContext::retire`).
        let table = show.stage.table();
        let columns = match g.stage.sync(table) {
            Ok(_) => g.stage.columns_for(table),
            Err(e) => {
                diagnostics.push(
                    Diagnostic::warning(
                        gpu_codes::GPU_BUILD,
                        format!("this epoch renders on the CPU: stage upload failed: {e}"),
                    )
                    .with_epoch(show.epoch),
                );
                return None;
            }
        };
        let Some(columns) = columns else {
            diagnostics.push(
                Diagnostic::warning(
                    gpu_codes::GPU_BUILD,
                    "this epoch renders on the CPU: the stage buffers are not resident",
                )
                .with_epoch(show.epoch),
            );
            return None;
        };
        let threads = u16::try_from(self.workers.threads()).unwrap_or(u16::MAX);
        let caps = g
            .ctx
            .engine_caps(threads, crate::gpu_backend::DEFAULT_MEM_BUDGET);
        let mut cx = GpuBuildCx {
            ctx: &g.ctx,
            pipelines: &g.pipelines,
            caps: &caps,
            states: &mut g.states,
            latency: g.latency,
            columns,
            remap,
            color_threshold: self.color_threshold,
        };
        let warm_before = g.ctx.warm_stats();
        let built = crate::gpu_show::build(&mut cx, show);
        g.pipelines.trim(PIPELINE_KEEP_EPOCHS);
        let warm = g.ctx.warm_stats();
        if warm.failures > warm_before.failures {
            // Every pipeline is executed once here, off Render (`lux_render::gpu::warm`); a
            // rejected warm-up leaves the show correct, but its first frames pay the driver's
            // first-use cost on Render.
            tracing::warn!(
                rejected = warm.failures - warm_before.failures,
                epoch = show.epoch.0,
                "GPU pipeline warm-up rejected; the first frames of this epoch may run late"
            );
        }
        match built {
            Ok((gpu, diags)) => {
                diagnostics.extend(diags);
                show.backend = BackendKind::Gpu;
                g.ctx.note_epoch(show.epoch);
                Some(Box::new(gpu))
            }
            Err(e) => {
                diagnostics.push(
                    Diagnostic::warning(
                        gpu_codes::GPU_BUILD,
                        format!("this epoch renders on the CPU: {e}"),
                    )
                    .with_epoch(show.epoch),
                );
                None
            }
        }
    }

    /// [`crate::gpu_show::probe`] of one instance program, memoised by its cache key. `None`
    /// when there is no live device (or it was lost during the probe).
    fn probe_cached(
        &mut self,
        key: &GraphCacheKey,
        program: &GraphProgram,
        stage: &lux_stage::CompiledStage,
        effect_inputs: bool,
    ) -> Option<Probe> {
        if let Some(p) = self.probe_memo.get(key, self.generation) {
            return Some(p);
        }
        let g = self.gpu.as_ref().filter(|g| !g.ctx.is_lost())?;
        let threads = u16::try_from(self.workers.threads()).unwrap_or(u16::MAX);
        let caps = g
            .ctx
            .engine_caps(threads, crate::gpu_backend::DEFAULT_MEM_BUDGET);
        let probe =
            crate::gpu_show::probe(&g.ctx, &g.pipelines, &caps, stage, program, effect_inputs);
        if g.ctx.is_lost() {
            // A loss during the probe says nothing about the program.
            return None;
        }
        self.probe_memo.put(*key, probe.clone(), self.generation);
        Some(probe)
    }

    /// 02 §10.4, "the previous pipeline stays live until the new one validates": when shader
    /// nodes of an instance differ from their last good versions and the device rejects the
    /// instance (`probe`), finds the fewest of those nodes whose last good versions make it
    /// build, and returns that program with an error at each substituted node (the code the
    /// rejection names, e.g. `E0707`, else `E0701`). `None`: keep `compiled` (it builds, it
    /// cannot run on the GPU for other reasons, no node has a last good version, or no
    /// substitution builds either; the GPU build then reports the node black with its error).
    fn shader_fallback(
        &mut self,
        src: &InstanceSrc<'_>,
        compiled: &Arc<ReusableCompile>,
        stage: &Arc<lux_stage::CompiledStage>,
        doc_stage: &lux_stage::doc::Stage,
        render_hz: f32,
        epoch: Epoch,
    ) -> Option<Fallback> {
        let candidates = self.shader_last_good.candidates(src.graph_id, src.graph);
        if candidates.is_empty() {
            return None;
        }
        let effect_inputs = matches!(src.owner, GraphOwner::Insert { .. });
        let reason = match self.probe_cached(src.key, &compiled.program, stage, effect_inputs)? {
            Probe::Rejected(reason) => reason,
            Probe::Accepted | Probe::Ineligible(_) => return None,
        };
        // Grow the substituted set in node order until the instance builds, then drop every
        // node it does not need (a valid edit next to a rejected one stays live).
        let mut chosen: Vec<NodeId> = Vec::with_capacity(candidates.len());
        let mut found = None;
        for node in candidates {
            chosen.push(node);
            if let Some(sub) =
                self.try_substitute(src, &chosen, stage, doc_stage, render_hz, effect_inputs)
            {
                found = Some(sub);
                break;
            }
        }
        let Some(mut found) = found else {
            tracing::warn!(
                graph = %src.graph_id,
                %reason,
                "the GPU rejected a shader version and its last good version does not build either"
            );
            return None;
        };
        let mut i = 0;
        while chosen.len() > 1 && i < chosen.len() {
            let mut fewer = chosen.clone();
            fewer.remove(i);
            match self.try_substitute(src, &fewer, stage, doc_stage, render_hz, effect_inputs) {
                Some(sub) => {
                    found = sub;
                    chosen = fewer;
                }
                None => i += 1,
            }
        }
        tracing::warn!(
            graph = %src.graph_id,
            nodes = ?chosen,
            %reason,
            "the GPU rejected a shader version; its last good version keeps running"
        );
        let code = crate::gpu_show::rejection_code(&reason).to_owned();
        let diagnostics = chosen
            .iter()
            .map(|node| {
                Diagnostic::error(
                    code.clone(),
                    format!(
                        "{}: {reason}; {}",
                        gpu_codes::SHADER_GPU_REJECTED_MSG,
                        gpu_codes::SHADER_LAST_GOOD_SUFFIX
                    ),
                )
                .with_target(format!("/graphs/{}/nodes/{node}", src.graph_id))
                .with_epoch(epoch)
            })
            .collect();
        Some(Fallback {
            sub: found,
            diagnostics,
        })
    }

    /// Compiles `src` with `nodes` at their last good versions (through the per-graph cache)
    /// and keeps it if it builds on the GPU.
    fn try_substitute(
        &mut self,
        src: &InstanceSrc<'_>,
        nodes: &[NodeId],
        stage: &Arc<lux_stage::CompiledStage>,
        doc_stage: &lux_stage::doc::Stage,
        render_hz: f32,
        effect_inputs: bool,
    ) -> Option<Substituted> {
        let graph = self
            .shader_last_good
            .substitute(src.graph_id, src.graph, nodes);
        let key = GraphCacheKey {
            structure: GraphCache::structure_hash(&graph, &self.registry),
            ..*src.key
        };
        let (compiled, impls) = if let Some(hit) = self.cache.get(&key) {
            let c = Arc::clone(&hit.compiled);
            let impls = lux_graph::compile::rebuild_impls(&c.recipes, stage, doc_stage);
            (c, impls)
        } else {
            let cx = CompileCx {
                backend: BackendKind::Gpu,
                registry: &self.registry,
                stage,
                doc_stage,
                render_hz,
                fusion: self.fusion,
            };
            let mut local = ParamTableBuilder::new();
            let taps: Vec<_> = src
                .taps
                .iter()
                .map(|(n, p)| (*n, p.as_str().into()))
                .collect();
            // RT-AUDIT: not an RT path; the same 01 §19.4 guard as the worker compiles.
            let ci = catch_unwind(AssertUnwindSafe(|| {
                GraphCompiler
                    .compile_with_taps(&graph, src.owner, src.prefix, &mut local, &cx, &taps)
            }))
            .ok()?;
            let (ci, impls) = ReusableCompile::split(ci);
            let ci = Arc::new(ci);
            self.cache.insert(
                key,
                CachedGraph {
                    compiled: Arc::clone(&ci),
                    types: Arc::clone(&ci.program.types),
                    plan: Arc::clone(&ci.program.plan),
                    generation: self.generation,
                },
            );
            (ci, impls)
        };
        if let Some(e) = self.cache.entries_mut(&key) {
            e.generation = self.generation;
        }
        match self.probe_cached(&key, &compiled.program, stage, effect_inputs)? {
            Probe::Accepted => Some(Substituted {
                graph,
                compiled,
                impls,
            }),
            Probe::Rejected(_) | Probe::Ineligible(_) => None,
        }
    }

    /// Records the shader nodes of every instance that built on the GPU as last good (02
    /// §10.4), except nodes with an error or a suspect mark (`W0704`) in their program, and
    /// drops the records of nodes that left the document.
    fn record_shader_versions(
        &mut self,
        doc: &Document,
        show: &CompiledShow,
        gpu: Option<&GpuShow>,
        graphs: &[(GraphId, lux_model::doc::graph::Graph)],
    ) {
        let mut seen: HashSet<(GraphId, NodeId)> = HashSet::new();
        for (i, (graph_id, graph)) in graphs.iter().enumerate() {
            seen.extend(graph.nodes.keys().map(|n| (*graph_id, *n)));
            let built =
                gpu.is_some_and(|g| matches!(g.instances().get(i), Some(GpuInstance::Kernels(_))));
            if !built {
                continue;
            }
            let Some(program) = show
                .instances
                .get(i)
                .and_then(|inst| show.graphs.get(inst.program as usize))
            else {
                continue;
            };
            let skip: HashSet<NodeId> = program
                .diagnostics
                .iter()
                .filter(|d| d.is_error() || d.code == "W0704")
                .filter_map(|d| node_of_target(d.target.as_deref()?))
                .collect();
            self.shader_last_good.record(*graph_id, graph, &skip);
        }
        self.shader_last_good.prune(doc, &seen);
    }

    /// Hit/miss counters of the per-graph compile reuse in the last compile.
    #[must_use]
    pub fn reuse_stats(&self) -> ReuseStats {
        self.reuse
    }

    /// Compile-only taps `(graph, node, output port)` on **every** instance of the graph,
    /// without preview slots or preview instances: tapped outputs are materialized and
    /// readable after `eval` ([`GraphRuntime::tap_frame`]) from the next compile on. Replaces
    /// the whole tap set (see [`Self::set_node_taps`]).
    pub fn set_taps(&mut self, taps: Vec<(GraphId, NodeId, String)>) {
        self.node_taps = taps
            .into_iter()
            .map(|(graph, node, port)| NodeTapRequest {
                slot: u16::MAX,
                generation: 0,
                session: 0,
                graph,
                node,
                at: Box::default(),
                doc_node: None,
                port: port.into_boxed_str(),
                instance: TapInstance::Every,
            })
            .collect();
    }

    /// Sets the open `node_tap` previews (01-10) for subsequent compiles: their outputs are
    /// materialized in the targeted instances, a [`GraphOwner::Preview`] instance is added
    /// per `(session, graph)`, and [`CompiledShow::node_taps`] binds each slot. Only the
    /// instances whose tap set changed recompile (the set is part of their cache key).
    pub fn set_node_taps(&mut self, taps: Vec<NodeTapRequest>) {
        self.node_taps = taps;
    }

    /// The open `node_tap` previews.
    #[must_use]
    pub fn node_taps(&self) -> &[NodeTapRequest] {
        &self.node_taps
    }

    /// Fusion on/off for subsequent compiles (debugging aid; `On` by default).
    pub fn set_fusion(&mut self, fusion: FusionMode) {
        if self.fusion != fusion {
            self.fusion = fusion;
            self.cache = GraphCache::default();
        }
    }

    /// The show of the last compile (the one Control publishes next or has published).
    #[must_use]
    pub fn previous(&self) -> Option<&Arc<CompiledShow>> {
        self.prev.as_ref()
    }

    /// `(arena bytes, devices)` the frame bus must be created with, once the first show has
    /// been compiled (Control creates the bus from this; later growth travels in
    /// `ShowSwap.encoded`).
    #[must_use]
    pub fn frame_bus_capacity(&self) -> Option<(usize, usize)> {
        self.encoded_capacity
    }

    /// Compiles `doc` at `render_hz` into the next epoch's swap package.
    ///
    /// # Errors
    /// [`CompileError::Panicked`] if a subsystem compiler panicked. The compiler's mirror of
    /// the published epoch is left unchanged in that case.
    pub fn compile(&mut self, doc: &Document, render_hz: f32) -> Result<ShowSwap, CompileError> {
        self.compile_with(doc, render_hz, None, &AtomicBool::new(false))
    }

    /// Compiles `doc` for the Compiler thread (01 §7.5): `epoch` is the epoch the scheduler
    /// assigned (raised to the successor of the previous epoch if it is not newer), and
    /// `cancel` is polled between phases.
    ///
    /// # Errors
    /// [`CompileError::Panicked`] as for [`Self::compile`]; [`CompileError::Cancelled`] if
    /// `cancel` was observed. In both cases the mirror of the published epoch is unchanged.
    pub fn compile_with(
        &mut self,
        doc: &Document,
        render_hz: f32,
        epoch: Option<Epoch>,
        cancel: &AtomicBool,
    ) -> Result<ShowSwap, CompileError> {
        self.compile_dirty(doc, render_hz, epoch, None, cancel)
    }

    /// [`Self::compile_with`] knowing the job's accumulated dirt (01 §7.5). A geometry-only
    /// edit ([`is_geometry_only`]) whose stage compile keeps the topology and the patch takes
    /// the **geometry fast path** (03 K6, §8.3): the swap carries the new stage only
    /// ([`ShowSwap::geometry_only`]), keeping the epoch, the graph programs and runtimes, the
    /// param table and slots, every node state (no remap) and the output plan and package (no
    /// plan rebuild). Anything else is a full compile.
    ///
    /// # Errors
    /// As [`Self::compile_with`].
    pub fn compile_dirty(
        &mut self,
        doc: &Document,
        render_hz: f32,
        epoch: Option<Epoch>,
        dirty: Option<&DirtySet>,
        cancel: &AtomicBool,
    ) -> Result<ShowSwap, CompileError> {
        // RT-AUDIT: not an RT path; the catch_unwind scope is the 01 §19.4 compile-job guard.
        let r = catch_unwind(AssertUnwindSafe(|| {
            self.compile_inner(doc, render_hz, epoch, dirty, cancel)
        }));
        match r {
            Ok(Some(swap)) => Ok(swap),
            Ok(None) => Err(CompileError::Cancelled),
            Err(payload) => {
                // A panic may have left the incremental output cache half-updated.
                self.output.clear();
                Err(CompileError::Panicked(panic_message(payload.as_ref())))
            }
        }
    }

    /// Connects the grace pool: fresh states whose key the Graveyard parked are revived.
    pub fn set_graveyard(&mut self, graveyard: Graveyard) {
        self.graveyard = Some(graveyard);
    }

    /// Reuse statistics of the last output-plan compile (04 §10.7).
    #[must_use]
    pub fn output_stats(&self) -> PlannerStats {
        self.output.last_stats()
    }

    /// Rebuilds the state of `node` in `instance` fresh at the next compile instead of
    /// carrying or migrating it (02 §8.6: the node panicked, its state may be corrupt).
    pub fn force_fresh(&mut self, instance: GraphInstanceId, node: NodeId) {
        self.force_fresh.insert((instance, node));
    }

    /// Forgets every incremental cache and the published-epoch mirror (Render lost its state,
    /// e.g. after a restart): the next compile carries nothing.
    pub fn reset(&mut self) {
        self.output.clear();
        self.prev_state_keys = Box::default();
        if let Some(prev) = self.prev.take() {
            // Keep epochs monotone across the reset.
            self.epoch_floor = prev.epoch;
        }
    }

    fn compile_inner(
        &mut self,
        doc: &Document,
        render_hz: f32,
        requested: Option<Epoch>,
        dirty: Option<&DirtySet>,
        cancel: &AtomicBool,
    ) -> Option<ShowSwap> {
        let floor = self.prev.as_ref().map_or(self.epoch_floor, |p| p.epoch);
        let epoch = match requested {
            Some(e) if e > floor => e,
            _ => floor.next(),
        };
        let cancelled = || cancel.load(Ordering::Relaxed);
        let mut diagnostics: Vec<Diagnostic> = Vec::new();
        if self.gpu.as_ref().is_some_and(|g| g.ctx.is_lost()) {
            // One-way within a process (01 §8.4, `BackendState`): after a loss the engine
            // stays on the CPU; the pipeline cache and carried GPU state die with the device.
            tracing::warn!("GPU device lost: compiling for the CPU until a device is re-created");
            self.gpu = None;
            self.probe_memo.clear();
        }
        let render_hz = sanitize_hz(render_hz, &mut diagnostics);
        // Programs are compiled for the backend that will run them (02 §6.9): GPU-only node
        // types (WGSL shaders) are E0501 + black on the CPU.
        let compile_backend = self.backend();

        // Stage (03), answering the graph programs' requests (03 §17.2 step 5).
        self.stage.set_requests(stage_requests(doc));
        let stage = self.stage.compile(&doc.stage);
        if cancelled() {
            return None;
        }
        if dirty.is_some_and(is_geometry_only)
            && let Some(prev) = self.prev.clone()
            && prev.render_hz.to_bits() == render_hz.to_bits()
            && prev.stage.table().topo_version == stage.table().topo_version
            && Arc::ptr_eq(&prev.stage.patch, &stage.patch)
            // Tap changes recompile the tapped instances (their tap set is in the cache key).
            && self.node_taps == self.prev_taps
            // A GPU epoch keeps its GPU half (positions are updated in place through
            // `StageGpu`); after a device loss the CPU recompile must not be skipped.
            && (prev.backend == BackendKind::Cpu || self.backend() == BackendKind::Gpu)
            && self.sync_stage_geometry(&prev, &stage)
        {
            return Some(self.geometry_swap(doc, &prev, stage));
        }
        let other_from = diagnostics.len();
        diagnostics.extend(stage.diagnostics.iter().cloned());
        let stage_end = diagnostics.len();
        let pixels = stage.table().len as usize;

        // Graph instances (02): every playable clip of every track (clip slots, or the M0 fixed
        // clip), then every insert effect (tracks, buses, master), in mixer order (05-6, 05-14).
        let mut params = ParamTableBuilder::new();
        let mut programs: Vec<Arc<GraphProgram>> = Vec::new();
        let mut instances: Vec<ProgramInstance> = Vec::new();
        let mut impls_per_instance = Vec::new();
        let mut lookup = Instances::default();
        let mut state_entries: Vec<(StateKey, StateInit)> = Vec::new();
        // The graph each instance was compiled from (index = instance), with any shader
        // nodes at their last good versions (02 §10.4).
        let mut compiled_graphs: Vec<(GraphId, lux_model::doc::graph::Graph)> = Vec::new();
        // Phase 1 (02 §6.16): resolve every instance to a cache hit or a worker job.
        let topology = stage_topology(&doc.stage);
        let registry_gen = self.registry.len() as u64;
        let doc_stage = Arc::new(doc.stage.clone());
        let mut jobs: Vec<TrackJob> = Vec::new();
        let mut wants = instance_wants(doc);
        // `node_tap` (01-10): targets per instance, plus never-mixed preview instances.
        let node_taps = self.node_taps.clone();
        let tap_plan = TapPlan::new(&node_taps, wants.iter().map(|w| (w.owner, w.graph)));
        for (owner, graph, session) in tap_plan.previews() {
            wants.push(InstanceWant {
                owner,
                graph,
                prefix: crate::node_tap::preview_prefix(session, graph),
                target: format!("/graphs/{graph}"),
                track: None,
                what: format!("node_tap preview of session {session}"),
            });
        }
        for want in wants {
            let InstanceWant {
                owner,
                graph: graph_id,
                prefix,
                target,
                track,
                what,
            } = want;
            let Some(graph) = doc.graphs.get(&graph_id) else {
                let effect = match owner {
                    GraphOwner::Insert { .. } => "passes its input through",
                    _ => "renders black",
                };
                diagnostics.push(
                    Diagnostic::error(
                        codes::GRAPH_MISSING,
                        format!("{what}: its graph is not in the document; it {effect}"),
                    )
                    .with_target(target)
                    .with_epoch(epoch),
                );
                continue;
            };
            let prefix = match ParamPath::new(&prefix) {
                Ok(p) => p,
                Err(e) => {
                    diagnostics.push(
                        Diagnostic::error(codes::PARAM_PREFIX, e.to_string())
                            .with_target(target)
                            .with_epoch(epoch),
                    );
                    continue;
                }
            };
            // Subgraphs are expanded against the document's graph library (02 §4.3). A host
            // that cannot be expanded stays (black + its diagnostic); its siblings expand.
            let expansion = lux_graph::subgraph::expand(graph, &|name: &str| {
                name.parse::<GraphId>()
                    .ok()
                    .and_then(|id| doc.graphs.get(&id))
                    .map(|g| g.as_ref().clone())
            });
            diagnostics.extend(
                expansion
                    .diagnostics
                    .into_iter()
                    .map(|d| d.with_epoch(epoch)),
            );
            let graph = expansion.graph;
            let taps: Vec<(NodeId, String)> = tap_plan.instance_taps(owner, graph_id);
            let key = GraphCacheKey {
                graph: graph_id,
                instance: owner.instance_id(),
                structure: GraphCache::structure_hash(&graph, &self.registry),
                registry: registry_gen,
                // Render rate, backend and the shader suspect set (M1c-B1 §7.2: a shader marked
                // suspect or re-enabled builds differently, W0704 / black).
                caps: u64::from(render_hz.to_bits())
                    | (u64::from(compile_backend as u8) << 32)
                    | (lux_graph::shader::suspect_generation() << 40),
                taps: taps_hash(&taps),
                topology,
            };
            let work = match self.cache.get(&key) {
                Some(hit) => Work::Hit(Arc::clone(&hit.compiled)),
                None => {
                    let registry = Arc::clone(&self.registry);
                    let stage = Arc::clone(&stage);
                    let doc_stage = Arc::clone(&doc_stage);
                    let graph = graph.clone();
                    let prefix = prefix.clone();
                    let taps = taps.clone();
                    let fusion = self.fusion;
                    let backend = compile_backend;
                    Work::Miss(self.workers.spawn(move || {
                        catch_unwind(AssertUnwindSafe(|| {
                            let cx = CompileCx {
                                backend,
                                registry: &registry,
                                stage: &stage,
                                doc_stage: &doc_stage,
                                render_hz,
                                fusion,
                            };
                            // Private builder: slots are re-registered in track order below.
                            let mut local = ParamTableBuilder::new();
                            let taps: Vec<_> =
                                taps.iter().map(|(n, p)| (*n, p.as_str().into())).collect();
                            GraphCompiler
                                .compile_with_taps(&graph, owner, &prefix, &mut local, &cx, &taps)
                        }))
                        .map_err(|p| panic_message(p.as_ref()))
                    }))
                }
            };
            jobs.push(TrackJob {
                track,
                graph_id,
                graph,
                owner,
                key,
                prefix,
                taps,
                work,
            });
        }
        // Phase 2: join in track order and assemble (the Compiler thread is the only
        // assembler, ERRATA E5).
        let mut stats = ReuseStats {
            total_hits: self.reuse.total_hits,
            ..ReuseStats::default()
        };
        for job in jobs {
            let (compiled, impls) = match job.work {
                Work::Hit(c) => {
                    stats.hits += 1;
                    let impls = lux_graph::compile::rebuild_impls(&c.recipes, &stage, &doc.stage);
                    (c, impls)
                }
                Work::Miss(h) => {
                    stats.misses += 1;
                    let res = h.join().map_err(|e| e.to_string()).and_then(|r| r);
                    match res {
                        Ok(ci) => {
                            let (ci, impls) = ReusableCompile::split(ci);
                            let ci = Arc::new(ci);
                            self.cache.insert(
                                job.key,
                                CachedGraph {
                                    compiled: Arc::clone(&ci),
                                    types: Arc::clone(&ci.program.types),
                                    plan: Arc::clone(&ci.program.plan),
                                    generation: self.generation,
                                },
                            );
                            (ci, impls)
                        }
                        Err(msg) => {
                            diagnostics.push(
                                Diagnostic::error(
                                    codes::GRAPH_COMPILE_PANIC,
                                    format!(
                                        "graph {} panicked in the compiler ({msg}); the track renders black",
                                        job.graph_id
                                    ),
                                )
                                .with_target(format!("/graphs/{}", job.graph_id))
                                .with_epoch(epoch),
                            );
                            continue;
                        }
                    }
                }
            };
            if let Some(e) = self.cache.entries_mut(&job.key) {
                e.generation = self.generation;
            }
            // 02 §10.4: a shader version the device rejects never replaces the running one;
            // the instance runs the nodes' last good versions instead (errors at the nodes).
            let fallback = if compile_backend == BackendKind::Gpu {
                self.shader_fallback(
                    &InstanceSrc {
                        graph_id: job.graph_id,
                        graph: &job.graph,
                        owner: job.owner,
                        prefix: &job.prefix,
                        taps: &job.taps,
                        key: &job.key,
                    },
                    &compiled,
                    &stage,
                    &doc.stage,
                    render_hz,
                    epoch,
                )
            } else {
                None
            };
            let (compiled, impls, job_graph, fallback_diags) = match fallback {
                Some(f) => (f.sub.compiled, f.sub.impls, f.sub.graph, f.diagnostics),
                None => (compiled, impls, job.graph, Vec::new()),
            };
            let (program, relink_diags) = lux_graph::compile::relink_params(
                &compiled.program,
                &compiled.live,
                &job_graph,
                &mut params,
            );
            diagnostics.extend(
                program
                    .diagnostics
                    .iter()
                    .cloned()
                    .chain(relink_diags)
                    .map(|d| {
                        let mut d = d.with_epoch(epoch);
                        if d.target.is_none() {
                            d.target = Some(format!("/graphs/{}", job.graph_id));
                        }
                        d
                    }),
            );
            diagnostics.extend(fallback_diags);
            // Spec F25 / M1c-B1 §5: every instance of a GPU-only node in a CPU show (its build
            // reported E0501 and renders black) adds W0503 at show level.
            if compile_backend == BackendKind::Cpu {
                diagnostics.extend(
                    program
                        .diagnostics
                        .iter()
                        // The backend gate's E0501 targets the node (the graph-kind E0501
                        // targets the graph).
                        .filter(|d| {
                            d.code == "E0501"
                                && d.target.as_deref().is_some_and(|t| t.contains("/nodes/"))
                        })
                        .map(|d| {
                            Diagnostic::warning(
                                codes::GPU_ONLY_IN_CPU_SHOW,
                                format!(
                                    "GPU-only node in a CPU show: {} (graph {}, instance {:?}) \
                                     renders black",
                                    d.target.as_deref().unwrap_or("a node"),
                                    job.graph_id,
                                    job.owner.instance_id()
                                ),
                            )
                            .with_target(
                                d.target
                                    .clone()
                                    .unwrap_or_else(|| format!("/graphs/{}", job.graph_id)),
                            )
                            .with_epoch(epoch)
                        }),
                );
            }
            let index = u32::try_from(instances.len()).unwrap_or(u32::MAX);
            let state_base = u32::try_from(state_entries.len()).unwrap_or(u32::MAX);
            state_entries.extend(program.state_entries());
            lookup.add(job.owner, index);
            instances.push(ProgramInstance {
                owner: job.owner,
                id: program.instance,
                track: job.track,
                program: index,
                state_base,
            });
            programs.push(Arc::new(program));
            impls_per_instance.push(impls);
            compiled_graphs.push((job.graph_id, job_graph));
        }
        let (node_tap_bindings, tap_diags) = tap_plan.bindings(&instances, &programs, epoch);
        diagnostics.extend(tap_diags);
        drop(tap_plan);
        stats.total_hits += u64::from(stats.hits);
        self.reuse = stats;
        self.cache.retain_generation(self.generation);
        self.probe_memo.retain_generation(self.generation);
        self.generation += 1;

        if cancelled() {
            return None;
        }

        // Mixer (05).
        let scopes = self.scopes.scopes(&doc.stage, &stage);
        let mixer_out = compile_mixer_with(
            &doc.mixer,
            &mut params,
            MixerCompileCx {
                instances: &lookup,
                scopes: Some(scopes.as_ref()),
                pixels: Some(pixels),
            },
        );
        drop(scopes);
        diagnostics.extend(
            mixer_out
                .diagnostics
                .iter()
                .map(|d| d.clone().with_epoch(epoch)),
        );
        let mixer_program = Arc::new(mixer_out.program);

        // Output plan (04), consuming the PatchTable (errata E4).
        let plan_cx = PlanCx {
            sacn_cid: Some(sacn_cid_for_project(doc.project.id.to_u128())),
            ..PlanCx::new(&self.ics, render_hz, epoch)
        };
        if cancelled() {
            return None;
        }
        let plan = self.output.compile(
            &doc.stage,
            &stage.patch,
            stage.table(),
            &mut params,
            &plan_cx,
        );
        diagnostics.extend(plan.diagnostics.iter().cloned());
        let plan = Arc::new(plan);

        // Receiver layout (03 §19) with resolved wire addresses.
        let mut layout = export_layout(&doc.stage, stage.table(), &stage.patch);
        resolve_layout(&plan, &mut layout);

        // Slots and slot carry (01 §5.3, §7.6).
        let params = Arc::new(params.build());
        let new_slots = params.initial_slots();
        let slot_carry = self
            .prev
            .as_ref()
            .map_or_else(Box::default, |p| params.carry_from(&p.params));

        // State plan against the previous published epoch (keep/fresh, 02 §8.5 / 01 §7.6).
        // Fresh-state panic recovery (02 §8.6): keys of nodes that panicked are rebuilt.
        let forced = std::mem::take(&mut self.force_fresh);
        let mut planned = plan_states_with(&self.prev_state_keys, &state_entries, |k| {
            forced.contains(&(k.instance, k.node))
        });
        // Grace-pool revive (01 §7.6, C38): a state rebuilt fresh whose key was parked by the
        // Graveyard (undo of a node removal within the grace period) gets its old object back.
        if let Some(graveyard) = &self.graveyard {
            for &i in &*planned.plan.reset {
                let i = i as usize;
                let (Some(key), Some(slot)) =
                    (planned.plan.keys.get(i), planned.new_states.get_mut(i))
                else {
                    continue;
                };
                if let Some(obj) = graveyard.revive(key)
                    && compatible(slot.as_ref(), &obj)
                {
                    // The fresh object is dropped here, on the Compiler thread.
                    *slot = Some(obj);
                }
            }
        }

        // Per-pixel state follows its pixels across a topology change (03 §9.4, E14).
        let pixel_remap = crate::remap::plan_pixel_remap(
            self.prev.as_ref().map(|p| p.stage.table()),
            stage.table(),
            stage.remap.as_ref(),
            &self.prev_state_keys,
            &state_entries,
            &mut planned,
        );

        // Runtimes (preallocated here; Render only moves them in).
        let runtimes: Box<[GraphRuntime]> = programs
            .iter()
            .zip(impls_per_instance)
            .zip(&instances)
            .map(|((program, impls), inst)| {
                GraphRuntime::new(Arc::clone(program), impls, pixels, inst.state_base)
            })
            .collect();
        let mixer = MixerRt::new(Arc::clone(&mixer_program), pixels);

        // Frame-bus buffers: replacement set only when the plan outgrew the circulating ones.
        let need = (plan.arena_bytes as usize, plan.devices.len());
        let encoded = match self.encoded_capacity {
            None => {
                self.encoded_capacity = Some(need);
                None
            }
            Some((arena, devices)) if need.0 > arena || need.1 > devices => {
                // Monotone growth: replacement buffers never shrink, so a partially consumed
                // set can always be superseded by a newer one (render.rs).
                let cap = (need.0.max(arena), need.1.max(devices));
                self.encoded_capacity = Some(cap);
                Some(Box::new([
                    EncodedBuffers::new(cap.0, cap.1),
                    EncodedBuffers::new(cap.0, cap.1),
                    EncodedBuffers::new(cap.0, cap.1),
                ]))
            }
            Some(_) => None,
        };

        let mut show = CompiledShow {
            epoch,
            render_hz,
            stage,
            graphs: programs.into(),
            instances: instances.into(),
            mixer: mixer_program,
            params,
            output_plan: plan,
            layout: Arc::new(layout),
            diagnostics: Arc::from([]),
            backend: BackendKind::Cpu,
            node_taps: node_tap_bindings,
        };
        if cancelled() {
            return None;
        }
        let gpu_remap = pixel_remap
            .as_ref()
            .filter(|_| self.gpu.is_some())
            .map(|r| GpuRemap::new(r, &self.prev_state_keys, &planned.plan.keys));
        let gpu = self.build_gpu(&mut show, gpu_remap.as_ref(), &mut diagnostics);
        self.record_shader_versions(doc, &show, gpu.as_deref(), &compiled_graphs);
        // Inner nodes of subgraphs are reported at their nested document paths (M1c-C1 X1).
        crate::origins::nest_compile_diagnostics(doc, &mut diagnostics);
        // Messages name what they are about, never by a bare id (M1c-C1 §3.7).
        crate::names::humanize_all(doc, &mut diagnostics);
        // Everything but the stage's own diagnostics (render rate, graphs, mixer, output plan,
        // GPU backend): a later geometry swap keeps these and replaces the stage's.
        self.other_diagnostics = diagnostics[..other_from]
            .iter()
            .chain(&diagnostics[stage_end..])
            .cloned()
            .collect();
        show.diagnostics = diagnostics.into();
        let show = Arc::new(show);
        self.prev = Some(Arc::clone(&show));
        self.prev_taps.clone_from(&node_taps);
        let prev_state_keys: Arc<[StateKey]> = Arc::from(std::mem::replace(
            &mut self.prev_state_keys,
            planned.plan.keys.clone(),
        ));

        Some(ShowSwap {
            show,
            migrations: planned.plan.migrate.clone(),
            state_plan: planned.plan,
            new_states: planned.new_states,
            pixel_remap,
            new_slots,
            slot_carry,
            runtimes,
            mixer: Some(mixer),
            encoded,
            prev_state_keys,
            applied: false,
            taps: crate::show::SwapTaps::default(),
            geometry_only: false,
            gpu,
        })
    }

    /// GPU side of the geometry fast path: a GPU epoch keeps its GPU half, so its stage
    /// buffers must carry the new geometry before the swap is published. Writes the header,
    /// positions and emitter ranges in place (one belt submission on this thread, ordered
    /// before Render's next submit). `false` (full recompile) if that is not possible.
    fn sync_stage_geometry(
        &mut self,
        prev: &CompiledShow,
        stage: &lux_stage::CompiledStage,
    ) -> bool {
        if prev.backend == BackendKind::Cpu {
            return true;
        }
        let Some(g) = self.gpu.as_mut() else {
            return false;
        };
        match g.stage.sync(stage.table()) {
            Ok(StageUploadPlan::GeometryOnly | StageUploadPlan::Unchanged) => true,
            Ok(StageUploadPlan::Full) => {
                // The kept GPU half binds the old set: rebuild it.
                tracing::debug!("geometry edit needed a full stage upload: recompiling");
                false
            }
            Err(e) => {
                tracing::warn!("in-place stage geometry upload failed: {e}");
                false
            }
        }
    }

    /// The geometry fast path: `prev` with the new `stage` (same epoch, programs, params,
    /// states and output plan). Render swaps the show `Arc` only, so running effects keep
    /// their state and values and Output keeps its package (03 L1: "pixels move next
    /// frame(s); running effects keep state").
    fn geometry_swap(
        &mut self,
        doc: &Document,
        prev: &Arc<CompiledShow>,
        stage: Arc<lux_stage::CompiledStage>,
    ) -> ShowSwap {
        let mut layout = export_layout(&doc.stage, stage.table(), &stage.patch);
        resolve_layout(&prev.output_plan, &mut layout);
        let diagnostics: Arc<[Diagnostic]> = stage
            .diagnostics
            .iter()
            .map(|d| d.clone().with_epoch(prev.epoch))
            .chain(self.other_diagnostics.iter().cloned())
            .collect();
        let show = Arc::new(CompiledShow {
            epoch: prev.epoch,
            render_hz: prev.render_hz,
            stage,
            graphs: Arc::clone(&prev.graphs),
            instances: Arc::clone(&prev.instances),
            mixer: Arc::clone(&prev.mixer),
            params: Arc::clone(&prev.params),
            output_plan: Arc::clone(&prev.output_plan),
            layout: Arc::new(layout),
            diagnostics,
            backend: prev.backend,
            node_taps: Arc::clone(&prev.node_taps),
        });
        self.prev = Some(Arc::clone(&show));
        ShowSwap {
            show,
            state_plan: lux_graph::state::StatePlan::default(),
            new_states: Box::default(),
            migrations: Box::default(),
            pixel_remap: None,
            new_slots: Box::default(),
            slot_carry: Box::default(),
            runtimes: Box::default(),
            mixer: None,
            encoded: None,
            prev_state_keys: Arc::from(Vec::new()),
            applied: false,
            taps: crate::show::SwapTaps::default(),
            geometry_only: true,
            gpu: None,
        }
    }
}

/// Result of one graph compile job.
type CompileResult = Result<CompiledInstance, String>;

/// A graph instance being assembled: a cache hit or a pending worker compile.
enum Work {
    Hit(Arc<ReusableCompile>),
    Miss(JobHandle<CompileResult>),
}

struct TrackJob {
    track: Option<TrackId>,
    graph_id: GraphId,
    /// The (subgraph-expanded) graph, for relinking live params with current values.
    graph: lux_model::doc::graph::Graph,
    owner: GraphOwner,
    key: GraphCacheKey,
    /// Param prefix of the instance.
    prefix: ParamPath,
    /// `node_tap` taps of the instance.
    taps: Vec<(NodeId, String)>,
    work: Work,
}

/// One instance as compiled, for [`ShowCompiler::shader_fallback`].
struct InstanceSrc<'a> {
    graph_id: GraphId,
    graph: &'a lux_model::doc::graph::Graph,
    owner: GraphOwner,
    prefix: &'a ParamPath,
    taps: &'a [(NodeId, String)],
    key: &'a GraphCacheKey,
}

/// An instance compiled with some shader nodes at their last good versions.
struct Substituted {
    graph: lux_model::doc::graph::Graph,
    compiled: Arc<ReusableCompile>,
    impls: Box<[lux_graph::NodeImpl]>,
}

/// What [`ShowCompiler::shader_fallback`] found: the instance to run instead and the errors
/// to report at the substituted nodes.
struct Fallback {
    sub: Substituted,
    diagnostics: Vec<Diagnostic>,
}

/// The node id of a diagnostic target `/graphs/{g}/nodes/{n}[/…]`.
fn node_of_target(target: &str) -> Option<NodeId> {
    let (_, rest) = target.split_once("/nodes/")?;
    rest.split('/').next()?.parse().ok()
}

/// Hash of the stage document (selections and pixel domains depend on all of it).
fn stage_topology(stage: &lux_stage::doc::Stage) -> u64 {
    let text = serde_json::to_string(stage).unwrap_or_default();
    text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Order-independent hash of a tap set.
fn taps_hash(taps: &[(NodeId, String)]) -> u64 {
    let mut v: Vec<String> = taps.iter().map(|(n, p)| format!("{n}:{p}")).collect();
    v.sort_unstable();
    v.join(",").bytes().fold(0x8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// A revived object may replace a fresh one only if it has the same shape.
fn compatible(fresh: Option<&StateObj>, revived: &StateObj) -> bool {
    match (fresh, revived) {
        (Some(StateObj::CpuBuf(a)), StateObj::CpuBuf(b)) => a.len() == b.len(),
        (Some(StateObj::Custom(_)), StateObj::Custom(_)) => true,
        _ => false,
    }
}

/// Content tracks in mixer layer order (`track_order`), then any tracks missing from it in id
/// order (the mixer diagnoses order problems itself).
/// Graph instances by owner, for the mixer compile.
#[derive(Debug, Default)]
struct Instances {
    clips: HashMap<(TrackId, ClipId), u32>,
    inserts: HashMap<InsertId, u32>,
}

impl Instances {
    fn add(&mut self, owner: GraphOwner, index: u32) {
        match owner {
            GraphOwner::Clip { track, clip, .. } => {
                self.clips.insert((track, clip), index);
            }
            GraphOwner::Insert { insert } => {
                self.inserts.insert(insert, index);
            }
            _ => {}
        }
    }
}

impl InstanceLookup for Instances {
    fn clip(&self, track: TrackId, clip: ClipId) -> Option<u32> {
        self.clips.get(&(track, clip)).copied()
    }

    fn insert(&self, insert: InsertId) -> Option<u32> {
        self.inserts.get(&insert).copied()
    }
}

/// One graph instance the show needs.
struct InstanceWant {
    owner: GraphOwner,
    graph: GraphId,
    /// Param prefix of the instance's live graph params.
    prefix: String,
    /// Diagnostic target.
    target: String,
    /// Track the instance plays on (`None`: bus and master inserts).
    track: Option<TrackId>,
    /// Human-readable owner, for diagnostics.
    what: String,
}

/// Every graph instance of `doc` in mixer order: per track its playable clips (slot order)
/// then its inserts; then bus inserts (bus order) and master inserts. An owner listed twice
/// (a clip id in two slots, an insert id in two chains) gets one instance.
fn instance_wants(doc: &Document) -> Vec<InstanceWant> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |w: InstanceWant| {
        if seen.insert(w.owner) {
            out.push(w);
        }
    };
    for track in tracks_in_order(doc) {
        let base = format!("/tracks/{}", track.id);
        for (_, clip, graph) in track.playable() {
            push(InstanceWant {
                owner: GraphOwner::Clip {
                    track: track.id,
                    clip,
                    voice: 0,
                },
                graph,
                prefix: format!("{base}/clips/{clip}/graph"),
                target: base.clone(),
                track: Some(track.id),
                what: format!("track {:?}", track.name.as_str()),
            });
        }
        insert_wants(&base, &track.inserts, Some(track.id)).for_each(&mut push);
    }
    let mut buses: Vec<_> = doc
        .mixer
        .master
        .bus_order
        .iter()
        .filter_map(|id| doc.mixer.buses.get(id))
        .collect();
    for (id, bus) in &doc.mixer.buses {
        if !doc.mixer.master.bus_order.contains(id) {
            buses.push(bus);
        }
    }
    for bus in buses {
        insert_wants(&format!("/buses/{}", bus.id), &bus.inserts, None).for_each(&mut push);
    }
    insert_wants("/master", &doc.mixer.master.inserts, None).for_each(&mut push);
    out
}

/// The instances of one insert chain under `base` (`/tracks/{t}`, `/buses/{b}`, `/master`).
fn insert_wants<'a>(
    base: &'a str,
    chain: impl IntoIterator<Item = &'a lux_mixer::model::Insert> + 'a,
    track: Option<TrackId>,
) -> impl Iterator<Item = InstanceWant> + 'a {
    chain.into_iter().map(move |ins| InstanceWant {
        owner: GraphOwner::Insert { insert: ins.id },
        graph: ins.graph,
        prefix: format!("{base}/inserts/{}/graph", ins.id),
        target: format!("{base}/inserts/{}", ins.id),
        track,
        what: format!("insert {:?}", ins.name.as_str()),
    })
}

fn tracks_in_order(doc: &Document) -> Vec<&lux_mixer::model::Track> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(doc.mixer.tracks.len());
    for id in &doc.mixer.track_order {
        if let Some(t) = doc.mixer.tracks.get(id)
            && seen.insert(*id)
        {
            out.push(t);
        }
    }
    for (id, t) in &doc.mixer.tracks {
        if seen.insert(*id) {
            out.push(t);
        }
    }
    out
}

/// Clamps the render rate into [`RENDER_HZ_RANGE`], falling back to [`DEFAULT_RENDER_HZ`].
fn sanitize_hz(hz: f32, diags: &mut Vec<Diagnostic>) -> f32 {
    let (lo, hi) = RENDER_HZ_RANGE;
    if hz.is_finite() && (lo..=hi).contains(&hz) {
        return hz;
    }
    let used = if hz.is_finite() {
        hz.clamp(lo, hi)
    } else {
        DEFAULT_RENDER_HZ
    };
    diags.push(Diagnostic::warning(
        codes::RENDER_RATE,
        format!("render rate {hz} Hz is outside [{lo}, {hi}] Hz; {used} Hz is used"),
    ));
    used
}

/// Text of a panic payload.
pub(crate) fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

/// The sACN CID of a project: stable across runs (receivers key sources by CID), derived from
/// the 128-bit project id. E1.31 §5.6 requires an RFC 4122 (now RFC 9562) UUID, so the version
/// (8, "custom") and variant bits are set rather than reinterpreting the ULID bits verbatim.
fn sacn_cid_for_project(project_id: u128) -> uuid::Uuid {
    uuid::Builder::from_custom_bytes(project_id.to_be_bytes()).into_uuid()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sacn_cid_is_an_rfc4122_uuid_and_stable() {
        let id = 0x0193_E000_0000_0000_0000_0000_2D20_0001_u128;
        let cid = sacn_cid_for_project(id);
        assert_eq!(cid.get_variant(), uuid::Variant::RFC4122);
        assert_eq!(cid.get_version_num(), 8);
        assert_eq!(cid, sacn_cid_for_project(id));
        assert_ne!(cid, sacn_cid_for_project(id + 1));
    }

    #[test]
    // Exact equality is intended: sanitize_hz returns constants verbatim.
    #[allow(clippy::float_cmp_const)]
    fn hz_sanitizing() {
        let mut d = Vec::new();
        assert_eq!(sanitize_hz(40.0, &mut d), 40.0);
        assert!(d.is_empty());
        assert_eq!(sanitize_hz(0.0, &mut d), 1.0);
        assert_eq!(sanitize_hz(f32::NAN, &mut d), DEFAULT_RENDER_HZ);
        assert_eq!(sanitize_hz(5000.0, &mut d), 1000.0);
        assert_eq!(d.len(), 3);
    }

    #[test]
    fn panic_messages() {
        let p: Box<dyn std::any::Any + Send> = Box::new("boom");
        assert_eq!(panic_message(p.as_ref()), "boom");
        let p: Box<dyn std::any::Any + Send> = Box::new(String::from("bang"));
        assert_eq!(panic_message(p.as_ref()), "bang");
        let p: Box<dyn std::any::Any + Send> = Box::new(7u8);
        assert_eq!(panic_message(p.as_ref()), "non-string panic payload");
    }
}
