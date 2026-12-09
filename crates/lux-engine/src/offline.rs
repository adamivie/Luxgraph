//! Offline rendering (01 G6, errata M0 `render-frames`): the exact Render tick of the live
//! engine, driven frame by frame on a [`VirtualClock`] from the calling thread.
//!
//! [`Offline`] owns the Render side; the frame-bus reader is handed to the caller so it can
//! read the encoded frames directly or feed an [`OutputScheduler`](lux_output::OutputScheduler)
//! (the zero-allocation and end-to-end tests do).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use lux_core::Clock;
use lux_core::VirtualClock;
use lux_core::clock::FrameGrid;
use lux_core::rt::{ControlEvent, FrameStats, Heartbeat, RtEvent};
use lux_core::time::{DeltaNs, Epoch, FrameIndex, MonoNs};
use lux_graph::FrameRef;
use lux_output::{FrameBusReader, FrameOut, frame_bus};
use lux_render::pool::build_render_pool;

use crate::engine::{EVENT_RING, EngineError, Prepared, RETIRED_RING, RT_EVENT_RING, SWAP_RING};
use crate::gpu_show::Latency;
use crate::render::{RenderCounters, RenderIo, Renderer, Retired, RtState};
use crate::show::{CompiledShow, ShowSwap};

/// Stats ring capacity offline (drained after every frame).
const OFFLINE_STATS_RING: usize = 64;

/// The Render side of an offline run.
#[derive(Debug)]
pub struct Offline {
    renderer: Renderer,
    pool: rayon::ThreadPool,
    clock: Arc<VirtualClock>,
    grid: FrameGrid,
    next: u64,
    show: Arc<CompiledShow>,
    swaps: rtrb::Producer<Box<ShowSwap>>,
    events: rtrb::Producer<ControlEvent>,
    retired: rtrb::Consumer<Retired>,
    rt_events: rtrb::Consumer<RtEvent>,
    stats: rtrb::Consumer<FrameStats>,
    violations: Arc<AtomicU64>,
    epoch_ack: Arc<AtomicU64>,
    node_faults: u64,
    /// Per-node timing on Render (`telemetry_frames`, M1c-C1 X5).
    node_timing: Arc<std::sync::atomic::AtomicBool>,
    /// The newest frame stats seen by [`Offline::housekeeping`].
    last_stats: Option<FrameStats>,
}

impl Offline {
    /// Builds the renderer for `prepared` with a `threads`-worker pool, starting the virtual
    /// clock at 0. Returns it with the frame-bus reader. The first epoch and the boot events
    /// are queued and take effect on the first [`Offline::step`].
    ///
    /// # Errors
    /// [`EngineError`] if the pool cannot be built or the render rate is unusable.
    pub fn new(prepared: Prepared, threads: usize) -> Result<(Self, FrameBusReader), EngineError> {
        Self::with_clock(prepared, threads, Arc::new(VirtualClock::new(MonoNs::ZERO)))
    }

    /// Like [`Offline::new`] on a caller-provided clock (shared with an output scheduler).
    ///
    /// # Errors
    /// See [`Offline::new`].
    pub fn with_clock(
        prepared: Prepared,
        threads: usize,
        clock: Arc<VirtualClock>,
    ) -> Result<(Self, FrameBusReader), EngineError> {
        lux_core::rt::log::init(crate::engine::RT_LOG_CAPACITY);
        let Prepared {
            compiler,
            mut swap,
            render_hz,
            bpm,
            boot_events,
            ..
        } = prepared;
        // Offline renders are frame-exact: each tick waits for its own GPU download, and the
        // master stays readable (`master()`) when the GPU colour path encodes the output.
        if let Some(g) = swap.gpu.as_mut() {
            g.set_latency(Latency::Synchronous);
            g.set_master_wanted(true);
        }
        let show = Arc::clone(&swap.show);
        let grid = FrameGrid::new(clock.now(), f64::from(render_hz))
            .map_err(|e| EngineError::io("render rate", std::io::Error::other(e.to_string())))?;
        let (mut swap_tx, swap_rx) = rtrb::RingBuffer::<Box<ShowSwap>>::new(SWAP_RING);
        let (retired_tx, retired_rx) = rtrb::RingBuffer::<Retired>::new(RETIRED_RING);
        let (mut ev_tx, ev_rx) = rtrb::RingBuffer::<ControlEvent>::new(EVENT_RING);
        let (rt_tx, rt_rx) = rtrb::RingBuffer::<RtEvent>::new(RT_EVENT_RING);
        let (stats_tx, stats_rx) = rtrb::RingBuffer::<FrameStats>::new(OFFLINE_STATS_RING);
        let (arena, devices) = compiler.frame_bus_capacity().unwrap_or((0, 0));
        let (bus_w, bus_r) = frame_bus(&FrameOut::empty(arena, devices));
        swap_tx
            .push(Box::new(swap))
            .map_err(|_| EngineError::RingFull("swap"))?;
        for ev in boot_events {
            ev_tx
                .push(ev)
                .map_err(|_| EngineError::RingFull("control event"))?;
        }
        let violations = Arc::new(AtomicU64::new(0));
        let node_timing = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let epoch_ack = Arc::new(AtomicU64::new(Epoch::BOOT.0));
        let io = RenderIo {
            swaps: swap_rx,
            retired: retired_tx,
            events: ev_rx,
            rt_events: rt_tx,
            stats: stats_tx,
            frame_bus: bus_w,
            epoch_ack: Arc::clone(&epoch_ack),
            heartbeat: Arc::new(Heartbeat::new()),
            rt_violations: Arc::clone(&violations),
            preview: None,
            readback: None,
            overlays: None,
            overrides: None,
            node_timing: Arc::clone(&node_timing),
        };
        let dyn_clock: Arc<dyn Clock> = clock.clone();
        let renderer = Renderer::new(RtState::new(bpm), io, dyn_clock, render_hz);
        let pool = build_render_pool(threads)?;
        Ok((
            Self {
                renderer,
                pool,
                clock,
                grid,
                next: 0,
                show,
                swaps: swap_tx,
                events: ev_tx,
                retired: retired_rx,
                rt_events: rt_rx,
                stats: stats_rx,
                violations,
                epoch_ack,
                node_faults: 0,
                node_timing,
                last_stats: None,
            },
            bus_r,
        ))
    }

    /// Turns per-node timing on Render on or off (what a `telemetry_frames` subscriber does
    /// on the serving engine; M1c-C1 X5).
    pub fn set_node_timing(&self, on: bool) {
        self.node_timing.store(on, Ordering::Relaxed);
    }

    /// The newest frame stats [`Offline::housekeeping`] drained.
    #[must_use]
    pub fn last_stats(&self) -> Option<&FrameStats> {
        self.last_stats.as_ref()
    }

    /// The show of the first epoch.
    #[must_use]
    pub fn show(&self) -> &Arc<CompiledShow> {
        &self.show
    }

    /// The virtual clock.
    #[must_use]
    pub fn clock(&self) -> &Arc<VirtualClock> {
        &self.clock
    }

    /// The frame grid.
    #[must_use]
    pub fn grid(&self) -> &FrameGrid {
        &self.grid
    }

    /// The render pool.
    #[must_use]
    pub fn pool(&self) -> &rayon::ThreadPool {
        &self.pool
    }

    /// Index of the next frame [`Offline::step`] renders.
    #[must_use]
    pub fn next_frame(&self) -> FrameIndex {
        FrameIndex(self.next)
    }

    /// Epoch Render acknowledged.
    #[must_use]
    pub fn acked_epoch(&self) -> Epoch {
        Epoch(self.epoch_ack.load(Ordering::Acquire))
    }

    /// Render counters.
    #[must_use]
    pub fn counters(&self) -> RenderCounters {
        self.renderer.counters()
    }

    /// Node faults reported so far.
    #[must_use]
    pub fn node_faults(&self) -> u64 {
        self.node_faults
    }

    /// Allocation violations counted by the caller's RT sections, if it reports them here.
    #[must_use]
    pub fn violations(&self) -> &Arc<AtomicU64> {
        &self.violations
    }

    /// Queues a control event for the next tick.
    ///
    /// # Errors
    /// [`EngineError::RingFull`].
    pub fn send(&mut self, ev: ControlEvent) -> Result<(), EngineError> {
        self.events
            .push(ev)
            .map_err(|_| EngineError::RingFull("control event"))
    }

    /// Queues a swap package for the next tick.
    ///
    /// # Errors
    /// [`EngineError::RingFull`].
    pub fn send_swap(&mut self, mut swap: ShowSwap) -> Result<(), EngineError> {
        if let Some(g) = swap.gpu.as_mut() {
            g.set_latency(Latency::Synchronous);
            g.set_master_wanted(true);
        }
        self.swaps
            .push(Box::new(swap))
            .map_err(|_| EngineError::RingFull("swap"))
    }

    /// Renders the next frame at its grid deadline (moving the clock there if it is
    /// behind). Allocation-free in steady state (the caller may wrap it in an `RtSection`).
    pub fn tick(&mut self) -> FrameIndex {
        let k = FrameIndex(self.next);
        let t = self.grid.deadline(k);
        self.clock.set(t);
        let pool = &self.pool;
        self.renderer.tick(k, t, DeltaNs(0), pool);
        self.next += 1;
        k
    }

    /// Control-side housekeeping after a tick (drops retired parts, counts faults). Not
    /// RT-safe: retired parts are freed here.
    pub fn housekeeping(&mut self) {
        while let Ok(item) = self.retired.pop() {
            drop(item);
        }
        while let Ok(s) = self.stats.pop() {
            self.last_stats = Some(s);
        }
        while let Ok(ev) = self.rt_events.pop() {
            if let RtEvent::NodeFault { .. } = ev {
                self.node_faults += 1;
            }
        }
    }

    /// Counters of the GPU path of the current epoch (`None`: the epoch renders on the CPU).
    #[must_use]
    pub fn gpu_stats(&self) -> Option<crate::gpu_show::GpuTickStats> {
        self.renderer.state().gpu.as_ref().map(|g| g.stats())
    }

    /// [`Offline::tick`] then [`Offline::housekeeping`].
    pub fn step(&mut self) -> FrameIndex {
        let k = self.tick();
        self.housekeeping();
        k
    }

    /// The master frame of the last tick.
    #[must_use]
    pub fn master(&self) -> Option<FrameRef<'_>> {
        self.renderer.master()
    }
}
