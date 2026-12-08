//! `CompiledShow` and `ShowSwap` (01 §7.4, §7.6), M0 subset.
//!
//! A compile produces two things:
//!
//! * the immutable [`CompiledShow`], shared through `Arc` (the engine's `ArcSwap`, the swap
//!   package, every `FrameOut` via its output plan), and
//! * the [`ShowSwap`] package: everything Render needs to switch epochs, allocated on Control and
//!   moved through the swap ring (C1). Render moves pointers only (tick step 0) and sends the
//!   emptied box back, refilled with the previous epoch's parts, through the retired ring (C2)
//!   so that nothing is dropped on the RT thread (01 S3).

use std::sync::Arc;

use lux_core::Diagnostic;
use lux_core::id::TrackId;
use lux_core::rt::SlotState;
use lux_core::time::Epoch;
use lux_graph::caps::BackendKind;
use lux_graph::state::StateKey;
use lux_graph::{GraphInstanceId, GraphOwner, GraphProgram, StateObj, StatePlan};
use lux_mixer::{MixerProgram, MixerRt};
use lux_model::ParamTable;
use lux_output::{EncodedBuffers, OutputPlan};
use lux_render::GraphRuntime;
use lux_stage::{CompiledStage, LayoutJson};

use crate::gpu_show::GpuShow;
use crate::node_tap::NodeTapBinding;
use crate::preview_bus::PreviewInput;
use crate::readback::ReadbackInput;

/// A live graph instance of the show: a clip of a track (clip slots or the M0 fixed clip) or
/// an insert effect (05-6, 05-14).
#[derive(Clone, Debug, PartialEq)]
pub struct ProgramInstance {
    /// Owner (`Clip { track, clip, voice: 0 }`, `Insert { insert }`, or the never-mixed
    /// `Preview { session, graph }` of an open `node_tap`).
    pub owner: GraphOwner,
    /// `hash(owner)`.
    pub id: GraphInstanceId,
    /// Track the instance plays on (`None`: bus and master inserts).
    pub track: Option<TrackId>,
    /// Index into `CompiledShow.graphs`.
    pub program: u32,
    /// First index of this instance's state in the `StateStore`.
    pub state_base: u32,
}

/// Immutable compile product, published via `ArcSwap` (01 §7.4). Invariant S1: fully
/// preallocated; Render never allocates to execute it.
#[derive(Debug)]
pub struct CompiledShow {
    /// Epoch.
    pub epoch: Epoch,
    /// Render rate the show was compiled for (Hz).
    pub render_hz: f32,
    /// Stage (PixelTable + PatchTable in M0).
    pub stage: Arc<CompiledStage>,
    /// Graph programs (index = instance index in M0: one program per instance).
    pub graphs: Arc<[Arc<GraphProgram>]>,
    /// Graph instances.
    pub instances: Arc<[ProgramInstance]>,
    /// Mixer program.
    pub mixer: Arc<MixerProgram>,
    /// Path ↔ slot table.
    pub params: Arc<ParamTable>,
    /// Output plan.
    pub output_plan: Arc<OutputPlan>,
    /// `layout_json` for receivers (03 §19), with wire addresses resolved by the output plan.
    pub layout: Arc<LayoutJson>,
    /// All diagnostics of this compile (stage, graphs, mixer, output plan).
    pub diagnostics: Arc<[Diagnostic]>,
    /// Backend this epoch renders on (owner: gpu). `Gpu` only when the swap carries a
    /// [`GpuShow`]; any fallback is in `diagnostics`.
    pub backend: BackendKind,
    /// `node_tap` preview bindings (owner: tap, 01-10): slot → tapped value of a primary
    /// and/or preview instance. Render fills the subscribed ones each tick
    /// ([`crate::node_tap::fill_node_taps`]).
    pub node_taps: Arc<[NodeTapBinding]>,
}

impl CompiledShow {
    /// Number of pixels of the stage.
    #[must_use]
    pub fn pixel_count(&self) -> usize {
        self.stage.table().len as usize
    }

    /// True if any diagnostic is an error.
    #[must_use]
    pub fn has_errors(&self) -> bool {
        lux_core::diag::has_errors(&self.diagnostics)
    }
}

/// Everything Render needs to switch epochs, moved through the swap ring (01 §7.6).
///
/// Built (allocated) on Control in M0. At tick step 0 Render *exchanges* each field with its
/// own copy, so after the swap the box holds the previous epoch's parts (old slots, old
/// runtimes, old mixer, old state objects) and travels back to Control through the retired
/// ring to be dropped there.
#[derive(Debug)]
pub struct ShowSwap {
    /// The show.
    pub show: Arc<CompiledShow>,
    /// State plan (02 §8.5 plugged into 01 §7.6, errata E2).
    pub state_plan: StatePlan,
    /// Fresh state objects (len = keys.len(); `None` for carried). After the swap: the
    /// previous store's leftovers.
    pub new_states: Box<[Option<StateObj>]>,
    /// `(old, new)` state migrations (02 §8.5; the same pairs as `state_plan.migrate`).
    pub migrations: Box<[(u32, u32)]>,
    /// Per-pixel state remap of a topology change (M1e, `crate::remap`); `None` otherwise.
    pub pixel_remap: Option<crate::remap::PixelRemapSwap>,
    /// New slot storage (doc values filled in). After the swap: the previous slots.
    pub new_slots: Box<[SlotState]>,
    /// `(old slot, new slot)` carry by path hash.
    pub slot_carry: Box<[(u32, u32)]>,
    /// Graph runtimes, index = instance index. After the swap: the previous runtimes.
    pub runtimes: Box<[GraphRuntime]>,
    /// Mixer runtime (`Some` when built; after the swap: the previous mixer, if any).
    pub mixer: Option<MixerRt>,
    /// Replacement encoded buffers when the plan grew (three, for the triple buffer, 01 §8.2).
    pub encoded: Option<Box<[EncodedBuffers; 3]>>,
    /// State keys of the epoch this swap replaces (old index → key). After the swap they
    /// name the leftovers in `new_states`, which the Graveyard parks in its grace pool.
    pub prev_state_keys: Arc<[StateKey]>,
    /// Set by Render when it applied the package (its fields then hold the previous epoch's
    /// parts).
    pub applied: bool,
    /// Replacement observation buffers (preview bus, readback) when the epoch outgrew the
    /// current ones; Control fills this after the compile. After the swap: the replaced ones.
    pub taps: SwapTaps,
    /// Geometry fast path (03 K6, §8.3): only `show` changed (new stage positions; same
    /// epoch, programs, params and output plan). Render replaces the show `Arc` and keeps its
    /// state store, slots, runtimes and mixer; Control ships no output package. Every other
    /// field is empty.
    pub geometry_only: bool,
    /// The GPU half of the epoch (owners: gpu, mixer; M1d D7) when it renders on the GPU.
    /// After the swap: the previous epoch's GPU half, if any (dropped on Control).
    pub gpu: Option<Box<GpuShow>>,
}

/// Observation buffers Render writes each tick (C8 readback, C9 preview bus), replaced through
/// the swap like the frame-bus buffers (01 §8.2): Control allocates, Render exchanges pointers,
/// the old ones travel back in the retired package.
#[derive(Debug, Default)]
pub struct SwapTaps {
    /// New preview-bus input (larger pixel capacity, or after a Render replacement).
    pub preview: Option<PreviewInput>,
    /// New readback buffer (sized for the epoch's slot count).
    pub readback: Option<ReadbackInput>,
}
