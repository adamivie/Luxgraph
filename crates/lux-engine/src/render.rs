//! The Render thread (01 §8.1, tick order per errata E19).
//!
//! M0 steps of one tick:
//!
//! | Step | Work |
//! |---|---|
//! | 0 | apply pending [`ShowSwap`]s (state install, slot carry, retire the old epoch, epoch ack) |
//! | 1a | drain transport events → `TransportState::apply` |
//! | 1b | `TransportState::advance(frame_time)` |
//! | 2 | remaining control events (stale epoch → discarded), then per-slot dezipper |
//! | 3 | `resolved = clamp(smoothed)` (no modulation in M0) |
//! | 4–6 | graphs + mixer → master frame |
//! | 7 | colour pass into `FrameOut.encoded` |
//! | 8 | publish on the frame bus, frame stats, heartbeat |
//!
//! The tick is allocation-free after warm-up: every buffer is preallocated by the compile and
//! moved in through the swap ring; retired parts travel back to Control. [`Renderer`] holds the
//! tick so that the live thread ([`render_main`]), the offline renderer and the zero-allocation
//! test all run exactly the same code.

use std::mem;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use lux_api::stream::pixels::{PixelTap, PixelsSubHeader};
use lux_color::LinearPlanes;
use lux_core::clock::{FrameGrid, GridPacer};
use lux_core::rt::OutputOverrides;
use lux_core::rt::stats::Phase;
use lux_core::rt::{
    ControlEvent, FixedRing, FrameFlags, FrameStats, GPU_NONE, Heartbeat, RtEvent, RtSection,
    SlotState, SlotTable, ThreadClass, promote_current_thread,
};
use lux_core::time::{DeltaNs, Epoch, FrameIndex, MonoNs};
use lux_core::{Clock, rt_log};
use lux_graph::{FrameCtx, FrameMut, FrameRef};
use lux_mixer::{MixCx, MixerRt, TrackSource, TransportCx};
use lux_output::render_overlay::{OverlayInstall, RenderOverlayCmd, RenderOverlayState};
use lux_output::{ColorState, EncodedBuffers, FrameBusWriter, install_black, run_color_pass_with};
use lux_render::gpu::timer::UNTRACKED;
use lux_render::{GraphRuntime, StateStore};
use lux_show::TransportState;

use crate::gpu_show::{ColorTick, GpuOut, GpuShow, GpuTick};
use crate::node_tap::{NodeTapBinding, TapTick, binding_bit, fill_node_taps, primary_marks};
use crate::preview_bus::{PreviewInput, PreviewTap};
use crate::preview_pack::PackLayout;
use crate::readback::ReadbackInput;
use crate::show::{CompiledShow, ShowSwap};
use crate::track_tap::TrackTapWriter;

/// Most control events drained per tick (01 §8.1); the remainder waits for the next tick.
pub const MAX_EVENTS_PER_TICK: usize = 4096;

/// Ticks run outside an [`RtSection`] at thread start (first-touch lazies, thread-locals).
pub const WARMUP_TICKS: u64 = 8;

/// Spin window of the Render pacer's hybrid sleep (01 §4.4).
pub const RENDER_SPIN: Duration = Duration::from_micros(300);

/// Capacity of the local overflow for retirements when the retired ring is full (01 §7.6).
const RETIRE_OVERFLOW: usize = 8;

/// Render-owned mutable state (01 §5.3 `RtState`, M0 subset).
#[derive(Debug)]
pub struct RtState {
    /// Current epoch.
    pub epoch: Epoch,
    /// Live-parameter slots.
    pub slots: SlotTable,
    /// The transport.
    pub transport: TransportState,
    /// Current show (`None` until the first swap).
    pub show: Option<Arc<CompiledShow>>,
    /// Graph runtimes (index = instance).
    pub runtimes: Box<[GraphRuntime]>,
    /// Mixer runtime.
    pub mixer: Option<MixerRt>,
    /// Node state.
    pub store: StateStore,
    /// The GPU half of the current epoch (`None`: the epoch renders on the CPU).
    pub gpu: Option<Box<GpuShow>>,
}

impl RtState {
    /// Empty state before the first swap: no show, transport stopped at `bpm`.
    #[must_use]
    pub fn new(bpm: f64) -> Self {
        Self {
            epoch: Epoch::BOOT,
            slots: SlotTable::default(),
            transport: TransportState::new(bpm),
            show: None,
            runtimes: Box::default(),
            mixer: None,
            store: StateStore::new(),
            gpu: None,
        }
    }
}

/// What Render sends back to Control for dropping off the RT thread (channel C2, 01 S3).
#[derive(Debug)]
pub enum Retired {
    /// A consumed swap package holding the previous epoch's parts, plus the previous show.
    Swap {
        /// The emptied package, refilled with the old slots, runtimes, mixer and state objects.
        swap: Box<ShowSwap>,
        /// The show that was current before the swap.
        old_show: Option<Arc<CompiledShow>>,
    },
    /// Frame-bus buffers replaced after the plan grew (01 §8.2).
    Encoded(Box<[EncodedBuffers; 3]>),
    /// A test-pattern / identify overlay that was replaced or cleared (panic, blackout, stop).
    Overlay(Box<OverlayInstall>),
}

/// Channels and shared handles of the Render thread.
#[derive(Debug)]
pub struct RenderIo {
    /// Swap ring (Control → Render, C1).
    pub swaps: rtrb::Consumer<Box<ShowSwap>>,
    /// Retired parts (Render → Control, C2).
    pub retired: rtrb::Producer<Retired>,
    /// Control events (C3).
    pub events: rtrb::Consumer<ControlEvent>,
    /// RT notifications (C6).
    pub rt_events: rtrb::Producer<RtEvent>,
    /// Frame stats (C10).
    pub stats: rtrb::Producer<FrameStats>,
    /// Frame bus (C7).
    pub frame_bus: FrameBusWriter,
    /// Epoch ack (C37): the epoch Render is executing.
    pub epoch_ack: Arc<AtomicU64>,
    /// Heartbeat (C17).
    pub heartbeat: Arc<Heartbeat>,
    /// Allocation-guard violations counted inside the RT sections of the Render thread.
    pub rt_violations: Arc<AtomicU64>,
    /// Preview bus (C9): written only for taps with subscribers.
    pub preview: Option<PreviewInput>,
    /// Readback (C8): resolved slot values, live masks and transport, every tick.
    pub readback: Option<ReadbackInput>,
    /// Test-pattern / identify overlays (Control → Render, M1e). `None` offline.
    pub overlays: Option<rtrb::Consumer<RenderOverlayCmd>>,
    /// Output overrides, read for blackout: an active blackout clears the overlay.
    pub overrides: Option<Arc<OutputOverrides>>,
    /// Per-node timing wanted (Control sets it while a `telemetry_frames` subscriber wants
    /// node timings; M1c-C1 X5): graph steps are timed on the CPU, kernels with timestamp
    /// queries on the GPU, and `FrameStats.nodes` is filled.
    pub node_timing: Arc<AtomicBool>,
}

/// Counters a [`Renderer`] keeps across ticks (diagnostics; not shared).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct RenderCounters {
    /// Ticks run.
    pub ticks: u64,
    /// Swaps applied.
    pub swaps: u64,
    /// Control events discarded (stale epoch, unknown slot, unsupported).
    pub events_discarded: u64,
    /// RT events dropped because the C6 ring was full.
    pub rt_events_dropped: u64,
    /// Frame stats dropped because the C10 ring was full.
    pub stats_dropped: u64,
    /// Retirements leaked because both the retired ring and the overflow were full.
    pub leaked_retirements: u64,
}

/// Fills `stats.nodes` from the instances' step timings of this tick (01 §17.1; M1c-C1 X5).
/// RT-safe: O(steps × 64).
fn record_node_timings(stats: &mut FrameStats, runtimes: &mut [GraphRuntime]) {
    for (i, rt) in runtimes.iter_mut().enumerate() {
        let instance = u32::try_from(i).unwrap_or(u32::MAX);
        rt.drain_step_timings(|node, cpu_ns| stats.add_cpu(instance, node, cpu_ns));
    }
}

/// Adds the GPU kernel times of the newest completed timestamp readback to `stats` (they
/// belong to a frame a few ticks back: the stream's `gpu_lag`). RT-safe.
fn record_gpu_timings(stats: &mut FrameStats, gpu: &mut GpuShow) {
    // Not measured until a timed frame completes (or ever, without timestamp queries).
    stats.gpu_frame_ns = GPU_NONE;
    if let Some((passes, span)) = gpu.take_gpu_times() {
        stats.gpu_frame_ns = span;
        for p in passes {
            if p.owner != UNTRACKED && p.instance != UNTRACKED {
                stats.add_gpu(p.instance, p.owner, p.ns);
            }
        }
    }
}

/// Graph instances seen by the mixer as track sources (05 §4.4: frames are borrowed, not
/// copied).
struct Tracks<'a, 'f> {
    runtimes: &'a mut [GraphRuntime],
    store: &'a mut StateStore,
    pool: &'a rayon::ThreadPool,
    fx: &'a FrameCtx<'f>,
    /// `node_tap` bindings of the show and the bits of those whose primary instance was
    /// evaluated this tick ([`crate::node_tap::primary_marks`]).
    taps: &'a [NodeTapBinding],
    tap_marks: u32,
}

impl TrackSource for Tracks<'_, '_> {
    fn eval(&mut self, instance: u32) -> Option<FrameRef<'_>> {
        self.tap_marks |= primary_marks(self.taps, instance);
        let rt = self.runtimes.get_mut(instance as usize)?;
        rt.eval(self.fx, self.store, self.pool)
    }

    /// Insert effects (05-6): the Effect graph reads the strip frame through its `in` input
    /// and its output replaces `out` (bounded copy into the mixer's preallocated scratch).
    fn eval_insert(&mut self, instance: u32, input: FrameRef<'_>, out: &mut FrameMut<'_>) -> bool {
        self.tap_marks |= primary_marks(self.taps, instance);
        let Some(rt) = self.runtimes.get_mut(instance as usize) else {
            return false;
        };
        match rt.eval_with_inputs(self.fx, self.store, self.pool, &[input]) {
            Some(f) if f.len() == out.len() => {
                lux_render::blend::copy(out, f);
                true
            }
            _ => false,
        }
    }
}

/// The Render tick and everything it owns. Runs on the Render thread (inside the render pool,
/// see [`render_main`]) or offline.
pub struct Renderer {
    state: RtState,
    io: RenderIo,
    clock: Arc<dyn Clock>,
    nominal_hz: f32,
    /// Event buffer of one tick (preallocated; transport events at 1a, the rest at 2).
    events: Vec<ControlEvent>,
    /// Replacement frame-bus buffers being swapped in where needed (entries before the
    /// count have been exchanged for circulating buffers).
    pending_encoded: Option<(Box<[EncodedBuffers; 3]>, usize)>,
    /// Retirements waiting for room in the retired ring.
    overflow: FixedRing<Retired, RETIRE_OVERFLOW>,
    first_frame_time: Option<MonoNs>,
    last_frame_time: Option<MonoNs>,
    pending_rate: Option<f32>,
    counters: RenderCounters,
    /// Active test-pattern / identify overlay (applied after the mixer).
    overlay: RenderOverlayState,
    /// A Panic event was applied this tick (clears the overlay).
    panic_seen: bool,
    /// Colour pass state carried from frame to frame (the power limiter, 04 §6.3), shared by
    /// the CPU colour pass and the GPU colour path.
    color: ColorState,
}

impl std::fmt::Debug for Renderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Renderer")
            .field("epoch", &self.state.epoch)
            .field("nominal_hz", &self.nominal_hz)
            .field("counters", &self.counters)
            .finish_non_exhaustive()
    }
}

impl Renderer {
    /// New renderer. `nominal_hz` is the grid rate (used for `dt` of the first frame).
    #[must_use]
    pub fn new(state: RtState, io: RenderIo, clock: Arc<dyn Clock>, nominal_hz: f32) -> Self {
        Self {
            state,
            io,
            clock,
            nominal_hz,
            events: Vec::with_capacity(MAX_EVENTS_PER_TICK),
            pending_encoded: None,
            overflow: FixedRing::default(),
            first_frame_time: None,
            last_frame_time: None,
            pending_rate: None,
            counters: RenderCounters::default(),
            overlay: RenderOverlayState::default(),
            panic_seen: false,
            color: ColorState::new(),
        }
    }

    /// Render-owned state (read-only).
    #[must_use]
    pub fn state(&self) -> &RtState {
        &self.state
    }

    /// Counters.
    #[must_use]
    pub fn counters(&self) -> RenderCounters {
        self.counters
    }

    /// The master frame of the last tick (black/empty before the first show). On the GPU
    /// backend this is the newest downloaded master (see [`crate::gpu_show::Latency`]).
    #[must_use]
    pub fn master(&self) -> Option<FrameRef<'_>> {
        if let Some(g) = self.state.gpu.as_ref() {
            return Some(g.master());
        }
        self.state.mixer.as_ref().map(MixerRt::output)
    }

    /// A rate change requested by `ControlEvent::SetRate` during the last tick (taken).
    pub fn take_rate_change(&mut self) -> Option<f32> {
        self.pending_rate.take()
    }

    /// Consumes the renderer, returning its state and channels (dropped by the caller, which
    /// is Control at shutdown).
    #[must_use]
    pub fn into_parts(self) -> (RtState, RenderIo) {
        (self.state, self.io)
    }

    /// Runs one tick for `frame` presented at `frame_time` (01 §8.1). RT-safe after warm-up.
    pub fn tick(
        &mut self,
        frame: FrameIndex,
        frame_time: MonoNs,
        wake_lateness: DeltaNs,
        pool: &rayon::ThreadPool,
    ) {
        let t_start = self.clock.now();
        let mut stats = FrameStats::new(frame, self.state.epoch);
        stats.wake_lateness_ns = clamp_i32(wake_lateness.0);
        let mut flags = FrameFlags::empty();
        if wake_lateness.0 > 0 && wake_lateness.0 as f64 > 1.0e9 / f64::from(self.nominal_hz) {
            flags |= FrameFlags::LATE;
        }
        self.flush_overflow();

        // 0. Swap.
        while let Ok(sw) = self.io.swaps.pop() {
            self.apply_swap(sw, frame);
        }
        stats.epoch = self.state.epoch;
        let t_swap = self.clock.now();
        stats.add_phase(Phase::Swap, ns_between(t_start, t_swap));

        // Timing of this frame.
        let first = *self.first_frame_time.get_or_insert(frame_time);
        let raw_dt = self.last_frame_time.map_or_else(
            || 1.0 / self.nominal_hz,
            |prev| frame_time.saturating_since(prev).as_secs_f32(),
        );
        self.last_frame_time = Some(frame_time);
        let show_t = frame_time.saturating_since(first).as_secs_f64();

        // 1a. Transport events; collect the rest for step 2.
        self.events.clear();
        while self.events.len() < MAX_EVENTS_PER_TICK {
            match self.io.events.pop() {
                Ok(ev) => self.events.push(ev),
                Err(_) => break,
            }
        }
        stats.events_drained = u16::try_from(self.events.len()).unwrap_or(u16::MAX);
        for ev in &self.events {
            if let ControlEvent::Transport(t) = ev
                && self.state.transport.apply(t, frame_time) == lux_show::ApplyOutcome::Unsupported
            {
                rt_log!(
                    Warn,
                    "transport op {} is not supported in this version",
                    t.op as u8
                );
                self.counters.events_discarded += 1;
            }
        }
        let t_drain_a = self.clock.now();

        // 1b. Transport advance.
        self.state.transport.advance(frame_time);
        let snap = self.state.transport.snapshot(frame_time);
        let t_advance = self.clock.now();
        stats.arr_ns = ns_between(t_drain_a, t_advance);

        // 2. Remaining events, then the dezipper.
        self.drain_overlays();
        let discarded = self.apply_events(frame);
        let blackout = self.io.overrides.as_ref().is_some_and(|o| o.blackout());
        if mem::take(&mut self.panic_seen) || blackout {
            // 01 §16.3 / 04 §10.8.1: panic and blackout stop test patterns and identify.
            if let Some(o) = self.overlay.clear() {
                self.retire(Retired::Overlay(o));
            }
        }
        stats.events_dropped = u16::try_from(discarded).unwrap_or(u16::MAX);
        if discarded > 0 {
            self.counters.events_discarded += u64::from(discarded);
            self.emit(RtEvent::EventsDiscarded { count: discarded });
        }
        let dt = raw_dt.clamp(0.0, lux_show::transport::DT_MAX);
        for s in self.state.slots.as_mut_slice() {
            s.step_smoothing(dt);
        }
        let t_drain = self.clock.now();
        stats.add_phase(
            Phase::Drain,
            ns_between(t_swap, t_drain).saturating_sub(stats.arr_ns),
        );

        // 3. Modulation (none in M0): resolved = clamp(smoothed).
        if let Some(show) = self.state.show.as_ref() {
            let metas = show.params.metas();
            for (s, m) in self.state.slots.as_mut_slice().iter_mut().zip(metas) {
                s.resolved = m.clamp(s.smoothed);
            }
        }
        let t_mod = self.clock.now();
        stats.add_phase(Phase::Modulation, ns_between(t_drain, t_mod));

        // 4–6. Graphs and mixer.
        let time = snap.time_info(show_t, dt, raw_dt, frame.0);
        let RtState {
            slots,
            show,
            runtimes,
            mixer,
            store,
            gpu,
            ..
        } = &mut self.state;
        let (Some(show), Some(mixer)) = (show.as_ref(), mixer.as_mut()) else {
            // No show yet: nothing to render or publish.
            self.finish_tick(stats, t_start, frame);
            return;
        };
        let fx = FrameCtx {
            time,
            stage: &show.stage.rt,
            slots: slots.as_slice(),
        };
        // Per-node timing (M1c-C1 X5): a relaxed load and a flag per instance.
        let timing = self.io.node_timing.load(Ordering::Relaxed);
        for rt in runtimes.iter_mut() {
            rt.set_step_timing(timing);
        }
        // Mixer frame context: quantized launches follow the transport grid, ramps the frame
        // time (05 §11, §16.3).
        let mix = MixCx {
            dt_s: Some(dt),
            transport: Some(TransportCx {
                beat: snap.beat,
                playing: snap.state == lux_show::transport::PlayStateTag::Playing,
                time_sig_num: snap.time_sig.num,
                time_sig_den: snap.time_sig.den,
            }),
        };
        let mut tap_marks = 0u32;
        let mut tap_previewed = 0u32;
        // Subscribed `node_tap` bindings (the GPU backend runs their preview instances when
        // the primary does not play; the CPU path evaluates those after the mix).
        let taps_wanted = match self.io.preview.as_ref() {
            Some(preview) if gpu.is_some() => show
                .node_taps
                .iter()
                .enumerate()
                .take(32)
                .filter(|(_, b)| preview.wants(PreviewTap::Node(b.slot)))
                .fold(0, |m, (i, _)| m | binding_bit(i)),
            _ => 0,
        };
        // Held-frame count of the GPU half before this tick (see `FrameFlags::GPU_HELD`).
        let mut gpu_held_before = 0u64;
        // The master preview (paced to its fastest stream, `master_due`): on the GPU backend
        // packed on the GPU in the streams' wire layout when they all want one the packer
        // serves (`preview_pack`); else the f32 master is downloaded for it. The GPU colour
        // path (04 §5.10) encodes unless an overlay must be applied to the master planes.
        let hz = self.nominal_hz;
        let master_due = self
            .io
            .preview
            .as_ref()
            .is_some_and(|p| p.master_due(frame, hz));
        let (pack_request, pack_pixels) = match (self.io.preview.as_ref(), gpu.as_ref()) {
            (Some(p), Some(g)) if g.packs_preview() => (p.pack_request(), g.pixels()),
            _ => (None, 0),
        };
        let preview_pack = pack_request.and_then(|r| {
            let sub = r.layout(pack_pixels);
            PackLayout::of(&sub).map(|l| (l, frame, frame_time))
        });
        // The f32 master is downloaded every tick while it feeds the preview (a download
        // every other tick would restart the master generation each time); not when the GPU
        // packer serves every master stream.
        let want_master = preview_pack.is_none()
            && self
                .io
                .preview
                .as_ref()
                .is_some_and(|p| p.wants(PreviewTap::Master));
        let color_on = self.overlay.current().is_none();
        let cpu_master = match gpu.as_mut() {
            // GPU backend (D7): one encoder, one submit; the master comes back through the
            // readback ring (held while none is ready or the device is lost).
            Some(g) => {
                gpu_held_before = g.stats().held;
                if timing {
                    record_gpu_timings(&mut stats, g);
                }
                // Track preview taps (E7): the GPU half downloads the wanted strips.
                let mut writer = self.io.preview.as_mut().and_then(|p| {
                    TrackTapWriter::new(p, mixer.program(), (show.epoch, frame, frame_time))
                });
                g.render(GpuTick {
                    runtimes,
                    store,
                    mixer,
                    slots: slots.as_slice(),
                    fx: &fx,
                    mix: &mix,
                    pool,
                    track_taps: writer.as_mut(),
                    taps: &show.node_taps,
                    taps_wanted,
                    timed: timing.then_some(frame.0),
                    color: ColorTick {
                        on: color_on,
                        want_master,
                        limiter: &mut self.color.limiter,
                        dt,
                    },
                    preview_pack: preview_pack.filter(|_| master_due),
                });
                if let (Some(packed), Some(preview)) = (g.take_packed(), self.io.preview.as_mut()) {
                    let sub = PixelsSubHeader {
                        first_pixel: packed.layout.first,
                        count: packed.layout.count,
                        format: packed.layout.format,
                        tap: PixelTap::Master,
                        decimate: packed.layout.decimate,
                    };
                    preview.write_packed(
                        (show.epoch, packed.frame, packed.frame_time),
                        pack_pixels,
                        sub,
                        packed.bytes,
                    );
                }
                None
            }
            None => {
                let mut tracks = Tracks {
                    runtimes,
                    store,
                    pool,
                    fx: &fx,
                    taps: &show.node_taps,
                    tap_marks: 0,
                };
                // Track preview taps (E7): wanted, bound slots resolved to strips this tick.
                let pixels = mixer.pixels();
                let writer = self.io.preview.as_mut().and_then(|p| {
                    TrackTapWriter::new(p, mixer.program(), (show.epoch, frame, frame_time))
                });
                let master = match writer {
                    Some(mut w) => {
                        let m = mixer.run_tapped(&mix, slots.as_slice(), &mut tracks, &mut w);
                        w.finish(pixels);
                        m
                    }
                    None => mixer.run_with(&mix, slots.as_slice(), &mut tracks),
                };
                tap_marks = tracks.tap_marks;
                Some(master)
            }
        };
        let master = match (cpu_master, gpu.as_ref()) {
            (Some(m), _) => m,
            (None, Some(g)) => g.master(),
            (None, None) => FrameRef {
                r: &[],
                g: &[],
                b: &[],
                w: &[],
                a: &[],
            },
        };
        let out = match gpu.as_ref() {
            Some(g) => g.output(),
            None => GpuOut::Master(master),
        };
        // The f32 master preview at the fastest stream's rate, not every tick: a 30 Hz Studio
        // stream of a 60 Hz show needs every other master (a 1 M-pixel copy each). Not when
        // the GPU packs it.
        if let Some(preview) = self.io.preview.as_mut()
            && master_due
            && preview_pack.is_none()
        {
            publish_master_preview(preview, &master, show.epoch, frame, frame_time);
        }
        let t_mix = self.clock.now();
        stats.add_phase(Phase::Graphs, ns_between(t_mod, t_mix));
        if timing {
            record_node_timings(&mut stats, runtimes);
        }

        // Faults → RtEvent::NodeFault (once each).
        let mut degraded = false;
        for (i, rt) in runtimes.iter_mut().enumerate() {
            if rt.faulted_count() > 0 {
                degraded = true;
            }
            let rt_events = &mut self.io.rt_events;
            let dropped = &mut self.counters.rt_events_dropped;
            rt.drain_faults(|node| {
                rt_log!(
                    Warn,
                    "node {} of instance {} faulted (quarantined)",
                    node,
                    i
                );
                let ev = RtEvent::NodeFault {
                    instance: u32::try_from(i).unwrap_or(u32::MAX),
                    node,
                };
                if rt_events.push(ev).is_err() {
                    *dropped += 1;
                }
            });
        }
        if degraded {
            flags |= FrameFlags::DEGRADED;
        }

        // 7. Colour pass into the back buffer: the CPU colour pass over the master planes, or
        // the arena the GPU colour path encoded (04 §5.10), published with the plan and epoch
        // it was encoded for (ERRATA E7: an arena inherited across a swap keeps the old ones).
        let (plan, out_epoch) = match out {
            GpuOut::Arena(a) => (a.plan, a.epoch),
            GpuOut::Master(_) => (&show.output_plan, show.epoch),
        };
        let back = self.io.frame_bus.back();
        let need = (plan.arena_bytes as usize, plan.devices.len());
        if back.encoded.capacity() < need.0 || back.encoded.written.len() < need.1 {
            swap_in_replacement(&mut self.pending_encoded, &mut back.encoded, need);
        }
        let fits = back.encoded.capacity() >= need.0 && back.encoded.written.len() >= need.1;
        if fits {
            match out {
                GpuOut::Arena(a) => {
                    // Every byte of the plan's arena comes from the GPU (gaps carry the black
                    // template there): a bounded copy, no `install_black`.
                    if let Some(dst) = back.encoded.arena.get_mut(..a.bytes.len()) {
                        dst.copy_from_slice(a.bytes);
                    }
                    for (i, w) in back.encoded.written.iter_mut().enumerate() {
                        *w = a.written.get(i).copied().unwrap_or(false);
                    }
                    back.encoded.plan_epoch = a.plan.epoch;
                }
                GpuOut::Master(master) => {
                    if back.encoded.plan_epoch != plan.epoch {
                        // First use of this buffer with this plan's layout: gaps carry its
                        // black template (bounded copy, once per buffer per epoch).
                        install_black(plan, &mut back.encoded);
                    }
                    let planes = self.overlay.apply_planes(
                        frame_time,
                        LinearPlanes {
                            r: master.r,
                            g: master.g,
                            b: master.b,
                            w: master.w,
                        },
                    );
                    run_color_pass_with(
                        plan,
                        planes,
                        slots.as_slice(),
                        &mut self.color,
                        dt,
                        &mut back.encoded,
                    );
                }
            }
        } else {
            rt_log!(
                Error,
                "frame buffer too small for the output plan ({} < {} bytes); frame not encoded",
                back.encoded.capacity(),
                need.0
            );
            flags |= FrameFlags::DEGRADED | FrameFlags::BLACK;
        }
        let t_color = self.clock.now();
        stats.add_phase(Phase::Color, ns_between(t_mix, t_color));
        // The GPU half presented its held frame: no newer download had completed (the GPU is
        // behind the grid, or the device is lost). `lux-engine bench` counts these.
        if gpu
            .as_ref()
            .is_some_and(|g| g.stats().held > gpu_held_before)
        {
            flags |= FrameFlags::GPU_HELD;
        }
        if let Some(g) = gpu.as_ref() {
            let t = g.tick_timing();
            stats.gpu_section_ns = t.phase_ns;
            stats.gpu_dispatches = t.dispatches;
            stats.gpu_latency_frames = t.latency_frames;
            stats.gpu_passes = t.passes;
            stats.gpu_done_age = t.done_age;
            if t.behind {
                flags |= FrameFlags::GPU_BEHIND;
            }
        }

        // 7½. `node_tap` previews (01-10): subscribed taps only, after the master's last use.
        if !show.node_taps.is_empty()
            && let Some(preview) = self.io.preview.as_mut()
        {
            if let Some(g) = gpu.as_ref() {
                (tap_marks, tap_previewed) = g.tap_marks();
            }
            fill_node_taps(
                &show.node_taps,
                tap_marks,
                tap_previewed,
                TapTick {
                    preview,
                    runtimes,
                    store,
                    fx: &fx,
                    pool,
                    epoch: show.epoch,
                    frame,
                    frame_time,
                },
            );
        }

        // 8. Publish.
        back.frame = frame;
        back.frame_time = frame_time;
        back.epoch = out_epoch;
        if !back.plan.as_ref().is_some_and(|p| Arc::ptr_eq(p, plan)) {
            // Refcount bump only; the old plan's last reference is held by Control (01 S3).
            back.plan = Some(Arc::clone(plan));
        }
        back.flags = flags;
        let node_count = u16::try_from(show.graphs.iter().map(|g| g.nodes.len()).sum::<usize>())
            .unwrap_or(u16::MAX);
        self.io.frame_bus.publish();
        if let Some(rb) = self.io.readback.as_mut() {
            let buf = rb.input_buffer_mut();
            buf.fill(show.epoch, frame, frame_time, slots.as_slice(), snap);
            // Meters of the backend that rendered (05-11): the GPU's newest download, or the
            // CPU mixer's reduction.
            // Power meters (04 §6.5) of the plan just encoded: the limiter state of the CPU
            // colour pass, or the GPU's it adopted with the presented arena. (Before the strip
            // meters: `plan` may borrow the mixer's master.)
            buf.fill_power(&self.color.limiter, &plan.power);
            buf.fill_meters(match gpu.as_ref() {
                Some(g) => g.meters(),
                None => Some(mixer.meters()),
            });
            // Clip launch state (the session grid of `live.state`): the CPU mixer runs the
            // launch control on both backends.
            buf.fill_play(mixer);
            rb.publish();
        }
        if self
            .pending_encoded
            .as_ref()
            .is_some_and(|(_, used)| *used >= 3)
            && let Some((done, _)) = self.pending_encoded.take()
        {
            self.retire(Retired::Encoded(done));
        }
        let t_pub = self.clock.now();
        stats.add_phase(Phase::Publish, ns_between(t_color, t_pub));
        stats.flags = flags;
        stats.node_count = node_count;
        self.finish_tick(stats, t_start, frame);
    }

    /// Frame stats, heartbeat and counters at the end of a tick.
    fn finish_tick(&mut self, mut stats: FrameStats, t_start: MonoNs, frame: FrameIndex) {
        let now = self.clock.now();
        stats.cpu_render_ns = ns_between(t_start, now);
        if self.io.stats.push(stats).is_err() {
            self.counters.stats_dropped += 1;
        }
        self.io.heartbeat.beat(frame.0, now);
        self.counters.ticks += 1;
    }

    /// Step 0 (01 §7.6 `apply_swap`): exchanges every part with the package's, so the box
    /// returns to Control holding the previous epoch. Allocation-free.
    fn apply_swap(&mut self, mut sw: Box<ShowSwap>, frame: FrameIndex) {
        if sw.geometry_only {
            // Geometry fast path: new positions, everything else stays (same epoch).
            sw.applied = true;
            let old_show = self.state.show.replace(Arc::clone(&sw.show));
            let epoch = self.state.epoch;
            if sw.taps.preview.is_some() {
                mem::swap(&mut self.io.preview, &mut sw.taps.preview);
            }
            if sw.taps.readback.is_some() {
                mem::swap(&mut self.io.readback, &mut sw.taps.readback);
            }
            self.counters.swaps += 1;
            self.emit(RtEvent::SwapApplied { epoch, frame });
            self.retire(Retired::Swap { swap: sw, old_show });
            return;
        }
        // Node state: carry per plan; the old store's leftovers go back in the box.
        let fresh = mem::take(&mut sw.new_states);
        sw.new_states = self.state.store.install(&sw.state_plan, fresh);
        if let Some(remap) = &sw.pixel_remap {
            crate::remap::run_jobs(remap, &sw.new_states, &mut self.state.store);
        }
        sw.applied = true;

        // Slots: carry live values by path hash.
        let mut new_slots = mem::take(&mut sw.new_slots);
        {
            let old = self.state.slots.as_slice();
            for &(o, n) in &sw.slot_carry {
                if let (Some(old), Some(new)) = (old.get(o as usize), new_slots.get_mut(n as usize))
                {
                    carry_slot(old, new);
                }
            }
        }
        let old_slots = mem::replace(&mut self.state.slots, SlotTable::new(new_slots));
        sw.new_slots = old_slots.into_inner();

        // Runtimes, mixer, GPU half, show.
        mem::swap(&mut self.state.runtimes, &mut sw.runtimes);
        mem::swap(&mut self.state.mixer, &mut sw.mixer);
        mem::swap(&mut self.state.gpu, &mut sw.gpu);
        if let (Some(new), Some(old)) = (self.state.gpu.as_mut(), sw.gpu.as_mut()) {
            // Hold the previous master (or GPU-encoded arena) until the new epoch's first
            // download (no black flash).
            new.inherit_master(old);
        }
        let old_show = self.state.show.replace(Arc::clone(&sw.show));
        let epoch = sw.show.epoch;
        self.state.epoch = epoch;

        // Replacement observation buffers: exchanged, the old ones ride back in the box.
        if sw.taps.preview.is_some() {
            mem::swap(&mut self.io.preview, &mut sw.taps.preview);
        }
        if sw.taps.readback.is_some() {
            mem::swap(&mut self.io.readback, &mut sw.taps.readback);
        }

        // Replacement frame buffers (supersede any partially consumed set).
        if let Some(enc) = sw.encoded.take()
            && let Some((prev, _)) = self.pending_encoded.replace((enc, 0))
        {
            self.retire(Retired::Encoded(prev));
        }

        self.counters.swaps += 1;
        self.emit(RtEvent::SwapApplied { epoch, frame });
        self.retire(Retired::Swap { swap: sw, old_show });
        self.io.epoch_ack.store(epoch.0, Ordering::Release);
    }

    /// Step 2: applies the non-transport events collected this tick. Returns the number
    /// discarded.
    fn apply_events(&mut self, frame: FrameIndex) -> u32 {
        let mut discarded = 0u32;
        let epoch = self.state.epoch;
        let metas = self.state.show.as_ref().map(|s| s.params.metas());
        for ev in &self.events {
            if ev.is_transport() {
                continue;
            }
            if ev.epoch().is_some_and(|e| e != epoch) {
                discarded += 1;
                continue;
            }
            let ok = match *ev {
                ControlEvent::SetSlot {
                    slot,
                    value,
                    smoothing_ms,
                    source,
                    ..
                } => self.state.slots.get_mut(slot).map(|s| {
                    s.live_value = value;
                    s.live_active = true;
                    s.live_source = source;
                    s.smoothing_ms = smoothing_ms;
                    s.last_change_frame = frame.0;
                }),
                ControlEvent::SetSlotNorm {
                    slot, norm, source, ..
                } => {
                    let meta = metas.and_then(|m| m.get(slot.index()));
                    match (self.state.slots.get_mut(slot), meta) {
                        (Some(s), Some(m)) => {
                            let n = if norm.is_finite() {
                                norm.clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            let v = m.min + (m.max - m.min) * n;
                            s.live_value = m.clamp([v, 0.0, 0.0, 0.0]);
                            s.live_active = true;
                            s.live_source = source;
                            s.last_change_frame = frame.0;
                            Some(())
                        }
                        _ => None,
                    }
                }
                ControlEvent::ReleaseSlot { slot, .. } => self.state.slots.get_mut(slot).map(|s| {
                    s.live_active = false;
                    s.last_change_frame = frame.0;
                }),
                ControlEvent::ReleaseAll => {
                    release_all(self.state.slots.as_mut_slice(), frame);
                    Some(())
                }
                ControlEvent::SetDocValue { slot, value, .. } => {
                    self.state.slots.get_mut(slot).map(|s| {
                        s.doc_value = value;
                        s.last_change_frame = frame.0;
                    })
                }
                ControlEvent::SetRate { hz } => {
                    if hz.is_finite() && hz > 0.0 {
                        self.pending_rate = Some(hz);
                        Some(())
                    } else {
                        None
                    }
                }
                ControlEvent::Panic => {
                    // 01 §16.3 step 2 (M0 subset): release all live overrides and reset node
                    // state; blackout is set by the sender through `OutputOverrides`.
                    release_all(self.state.slots.as_mut_slice(), frame);
                    let n = u32::try_from(self.state.store.len()).unwrap_or(u32::MAX);
                    self.state.store.reset(0..n);
                    self.panic_seen = true;
                    Some(())
                }
                // Triggers have no M0 consumer; later variants are not produced in M0.
                _ => None,
            };
            if ok.is_none() {
                discarded += 1;
            }
        }
        discarded
    }

    fn emit(&mut self, ev: RtEvent) {
        if self.io.rt_events.push(ev).is_err() {
            self.counters.rt_events_dropped += 1;
        }
    }

    /// Sends a retirement to Control; parks it locally if the ring is full (01 §7.6).
    /// Applies queued overlay commands, retiring replaced overlays.
    fn drain_overlays(&mut self) {
        while let Some(cmd) = self.io.overlays.as_mut().and_then(|r| r.pop().ok()) {
            if let Some(old) = self.overlay.apply_cmd(cmd) {
                self.retire(Retired::Overlay(old));
            }
        }
    }

    fn retire(&mut self, item: Retired) {
        let item = match self.io.retired.push(item) {
            Ok(()) => return,
            Err(rtrb::PushError::Full(item)) => item,
        };
        if let Err(item) = self.overflow.push(item) {
            // Bounded leak instead of a stall or an RT-thread drop (01 §7.6).
            self.counters.leaked_retirements += 1;
            rt_log!(
                Error,
                "retired ring and overflow full; leaking one retirement"
            );
            #[allow(clippy::mem_forget)] // documented 01 §7.6 policy
            mem::forget(item);
        }
    }

    fn flush_overflow(&mut self) {
        while self.io.retired.slots() > 0 {
            let Some(item) = self.overflow.pop() else {
                break;
            };
            if let Err(rtrb::PushError::Full(item)) = self.io.retired.push(item) {
                // Cannot happen (a slot was free); keep it rather than drop it here.
                let _ = self.overflow.push(item);
                break;
            }
        }
    }
}

/// Copies the master frame into the preview bus when the master tap has subscribers (tick
/// step 6½). Real-time safe: bounded copy into the preallocated frame, no allocation.
fn publish_master_preview(
    preview: &mut PreviewInput,
    master: &FrameRef<'_>,
    epoch: Epoch,
    frame: FrameIndex,
    frame_time: MonoNs,
) {
    preview.write(PreviewTap::Master, |f| {
        f.epoch = epoch;
        f.frame = frame;
        f.frame_time = frame_time;
        f.frozen = false;
        let n = master.r.len().min(f.rgba.len());
        let at = |plane: &[f32], i: usize| plane.get(i).copied().unwrap_or(0.0);
        for (i, px) in f.rgba.iter_mut().enumerate().take(n) {
            *px = [
                at(master.r, i),
                at(master.g, i),
                at(master.b, i),
                at(master.w, i),
            ];
        }
        f.len = u32::try_from(n).unwrap_or(u32::MAX);
    });
}

/// Copies the live part of a slot across epochs (01 §7.6 "live slot values").
fn carry_slot(old: &SlotState, new: &mut SlotState) {
    new.live_value = old.live_value;
    new.live_active = old.live_active;
    new.live_source = old.live_source;
    new.smoothed = old.smoothed;
    new.arr_overridden = old.arr_overridden;
    if old.live_active {
        new.smoothing_ms = old.smoothing_ms;
    }
}

fn release_all(slots: &mut [SlotState], frame: FrameIndex) {
    for s in slots {
        if s.live_active {
            s.live_active = false;
            s.last_change_frame = frame.0;
        }
    }
}

/// Swaps the next unconsumed replacement buffer into `slot`; the circulating buffer takes its
/// place in the set, which is retired once all three entries have been exchanged (01 §8.2).
/// The triple buffer holds exactly three buffers, so three exchanges replace all of them.
fn swap_in_replacement(
    pending: &mut Option<(Box<[EncodedBuffers; 3]>, usize)>,
    slot: &mut EncodedBuffers,
    need: (usize, usize),
) {
    let Some((set, used)) = pending.as_mut() else {
        return;
    };
    if let Some(fresh) = set.get_mut(*used)
        && fresh.capacity() >= need.0
        && fresh.written.len() >= need.1
    {
        mem::swap(fresh, slot);
        *used += 1;
    }
}

#[inline]
fn ns_between(a: MonoNs, b: MonoNs) -> u32 {
    u32::try_from(b.0.saturating_sub(a.0)).unwrap_or(u32::MAX)
}

#[inline]
fn clamp_i32(v: i64) -> i32 {
    i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX })
}

/// Parameters of the live Render thread.
#[derive(Debug)]
pub struct RenderThreadCfg {
    /// Render rate.
    pub hz: f32,
    /// Stop flag (set by Control / signals).
    pub stop: Arc<AtomicBool>,
    /// Set if the Render loop died from a panic outside node isolation.
    pub failed: Arc<AtomicBool>,
}

/// Runs the Render loop until `cfg.stop` is set and returns the renderer for disposal on
/// Control.
///
/// The loop runs *inside* the render pool (`pool.install`), so parallel graph evaluation from
/// the loop is allocation-free (lux-render: no injector use). The pool worker running the loop
/// is promoted to `ThreadClass::Rt`. Every tick after [`WARMUP_TICKS`] runs inside an
/// [`RtSection`]; violations are added to `io.rt_violations`.
///
/// A panic outside node isolation (mixer, colour, swap code) stops the loop: `cfg.failed` and
/// `cfg.stop` are set so the engine shuts down gracefully (thread restart is M1, 01 §16.4).
#[must_use]
pub fn render_main(
    renderer: Renderer,
    pool: &rayon::ThreadPool,
    cfg: &RenderThreadCfg,
) -> Option<Renderer> {
    let hz = f64::from(cfg.hz);
    pool.install(move || {
        let promo = promote_current_thread(ThreadClass::Rt, None);
        if !promo.is_full() {
            rt_log!(Info, "render thread priority: degraded promotion");
        }
        let mut renderer = renderer;
        let clock = Arc::clone(&renderer.clock);
        let Ok(grid) = FrameGrid::aligned(hz) else {
            rt_log!(Error, "invalid render rate; render loop not started");
            cfg.failed.store(true, Ordering::Release);
            cfg.stop.store(true, Ordering::Release);
            return Some(renderer);
        };
        let mut pacer = GridPacer::new(grid, clock.now(), GridPacer::DEFAULT_MAX_LATE_PERIODS);
        let mut ticks: u64 = 0;
        // RT-AUDIT: top-level unwind guard of the Render thread (01 §16.4); not entered per
        // tick on the happy path beyond the catch_unwind frame itself.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            while !cfg.stop.load(Ordering::Acquire) {
                let timing = pacer.wait_next(&*clock, RENDER_SPIN);
                if cfg.stop.load(Ordering::Acquire) {
                    break;
                }
                let section = (ticks >= WARMUP_TICKS).then(RtSection::enter);
                renderer.tick(timing.frame, timing.deadline, timing.lateness, pool);
                if let Some(rate) = renderer.take_rate_change()
                    && pacer.set_rate(f64::from(rate)).is_ok()
                {
                    renderer.nominal_hz = rate;
                    renderer.emit(RtEvent::RateChanged { hz: rate });
                }
                if let Some(s) = section {
                    let v = s.violations();
                    if v > 0 {
                        renderer.io.rt_violations.fetch_add(v, Ordering::Relaxed);
                    }
                }
                ticks += 1;
            }
        }));
        match result {
            Ok(()) => Some(renderer),
            Err(_) => {
                rt_log!(Error, "render loop panicked; stopping the engine");
                cfg.failed.store(true, Ordering::Release);
                cfg.stop.store(true, Ordering::Release);
                // The renderer was moved into the closure by reference; it is still owned
                // here and returned for disposal off the RT path.
                Some(renderer)
            }
        }
    })
}
