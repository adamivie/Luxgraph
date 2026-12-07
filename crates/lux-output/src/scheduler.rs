//! The Output thread loop (04 §10, 01 §8.3), M0: TimerQueue of device sends, FreeRun and
//! FrameLocked (fixed offset) timing, Burst pacing, armed/blackout/freeze from
//! `OutputOverrides`, sync packets after data, plan switch exactly on the first frame of a new
//! epoch (errata E7), graceful shutdown (black frame + sACN stream-terminated ×3).
//!
//! Split between non-RT and RT work:
//!
//! * [`OutputRtPackage::build`] (Control, before the plan's first frame) opens the sockets and
//!   preallocates every per-device buffer (latch, mutable header copies, sequence counters,
//!   sync templates) and the fixed-capacity [`TimerQueue`];
//! * [`OutputScheduler::install`] hands the package to the scheduler; it becomes active on the
//!   first `FrameOut` whose epoch equals the package epoch (04 §10.7);
//! * [`OutputScheduler::run_once`] is the steady state: no allocation, no locks, no blocking
//!   syscalls besides the hybrid sleep and non-blocking `sendmmsg`/`send_to`.
//!
//! Hot-swap (04 §10.7, M1): packages are built on the Compiler thread with
//! [`OutputRtPackage::build_with`] against the previous package's [`PackageMirror`] (sockets are
//! shared, devices know their predecessor). At activation the new package takes over sequence
//! numbers (per universe), latches and schedule phase of every device with the same carry key,
//! and the old package terminates sACN universes that disappeared. Replaced packages are parked
//! in fixed retirement slots and handed back through C30 (`output_retired_ring`) for the
//! Graveyard to drop; Output never drops a package or a socket.
//!
//! If a frame arrives for an epoch without an installed package, the previous package keeps
//! running (its frame jobs hold their latch for frames of another epoch) and the event is
//! counted in [`OutputCounters::missing_packages`]; Output never builds packages itself.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::time::Duration;

use lux_core::Diagnostic;
use lux_core::clock::{Clock, FrameGrid};
use lux_core::rt::overrides::OverrideSnapshot;
use lux_core::rt::{FrameFlags, OutputOverrides};
use lux_core::rt_log;
use lux_core::time::{Epoch, FrameIndex, MonoNs};

use crate::encode::{EncoderKind, SendCtx, SeqState, artnet};
use crate::frame::{FrameBusReader, FrameOut};
use crate::net::{BATCH_MAX, Datagram, SocketConfig, UdpSender};
use crate::overlay::{AdaptiveOffset, DimClasses};
use crate::plan::{DevicePlan, DeviceTimingRt, OutputPlan};

#[path = "scheduler_fx.rs"]
mod fx;

/// Default spin window of the hybrid sleep (01 §4.4).
pub const DEFAULT_SPIN_WINDOW: Duration = Duration::from_micros(300);
/// The loop wakes at least this often (overrides, stop flag).
pub const MAX_IDLE: Duration = Duration::from_millis(10);
/// Jobs due within this window of a wake run in the same wake (04 §10.2).
pub const COALESCE_NS: u64 = 50_000;
/// Delay between the last data packet of a sync group and its sync packet (04 §10.4).
pub const SYNC_GUARD_NS: u64 = 300_000;
/// Stream-terminated packets per sACN universe (E1.31 §6.2.6).
pub const SACN_TERMINATE_COUNT: u8 = 3;
/// Render rate assumed when a plan carries none.
const FALLBACK_RENDER_HZ: f64 = 60.0;

/// Output counters (channel C11), read by Control for the 5 s summary.
#[derive(Debug, Default)]
pub struct OutputCounters {
    /// Datagrams sent.
    pub packets: AtomicU64,
    /// Bytes sent.
    pub bytes: AtomicU64,
    /// Device frames sent.
    pub device_frames: AtomicU64,
    /// Send errors.
    pub errors: AtomicU64,
    /// Sends later than one device period.
    pub late: AtomicU64,
    /// Datagrams dropped because the socket would block (`EAGAIN`/`ENOBUFS`).
    pub eagain: AtomicU64,
    /// FrameLocked device frames sent without a new render frame (01 §4.5 `late_frames`).
    pub stale_frames: AtomicU64,
    /// Largest send lateness since the last [`OutputCounters::take_max_lateness_ns`].
    pub max_lateness_ns: AtomicU64,
    /// Epoch of the active output package (`output_epoch_ack`, 04 §10.7; 0 = none).
    pub active_epoch: AtomicU64,
    /// Retired packages leaked because the scheduler's retirement slots were full (C30
    /// overflow policy, 01 §7.6: a bounded leak instead of an RT-thread drop).
    pub leaked_retirements: AtomicU64,
    /// Frames seen for an epoch whose package was not installed (the previous package keeps
    /// running; counted once per epoch).
    pub missing_packages: AtomicU64,
    /// Package activations (hot-swaps) performed.
    pub activations: AtomicU64,
}

/// A copy of [`OutputCounters`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct OutputCountersSnapshot {
    /// Datagrams sent.
    pub packets: u64,
    /// Bytes sent.
    pub bytes: u64,
    /// Device frames sent.
    pub device_frames: u64,
    /// Send errors.
    pub errors: u64,
    /// Late sends.
    pub late: u64,
    /// Would-block drops.
    pub eagain: u64,
    /// Stale FrameLocked frames.
    pub stale_frames: u64,
    /// Active epoch.
    pub active_epoch: u64,
    /// Retired packages leaked because the retirement slots were full (01 §7.6 overflow
    /// policy; must stay 0).
    pub leaked_retirements: u64,
}

impl OutputCounters {
    /// Snapshot `(packets, bytes, device_frames, errors, late)`.
    #[must_use]
    pub fn snapshot(&self) -> (u64, u64, u64, u64, u64) {
        (
            self.packets.load(Ordering::Relaxed),
            self.bytes.load(Ordering::Relaxed),
            self.device_frames.load(Ordering::Relaxed),
            self.errors.load(Ordering::Relaxed),
            self.late.load(Ordering::Relaxed),
        )
    }

    /// All counters.
    #[must_use]
    pub fn snapshot_full(&self) -> OutputCountersSnapshot {
        OutputCountersSnapshot {
            packets: self.packets.load(Ordering::Relaxed),
            bytes: self.bytes.load(Ordering::Relaxed),
            device_frames: self.device_frames.load(Ordering::Relaxed),
            errors: self.errors.load(Ordering::Relaxed),
            late: self.late.load(Ordering::Relaxed),
            eagain: self.eagain.load(Ordering::Relaxed),
            stale_frames: self.stale_frames.load(Ordering::Relaxed),
            active_epoch: self.active_epoch.load(Ordering::Acquire),
            leaked_retirements: self.leaked_retirements.load(Ordering::Relaxed),
        }
    }

    /// Returns and resets the maximum send lateness (pacing log every 5 s).
    pub fn take_max_lateness_ns(&self) -> u64 {
        self.max_lateness_ns.swap(0, Ordering::Relaxed)
    }
}

/// Per-device health counters (04 §12.1 inputs; M0: counters only). Shared with Control via
/// [`OutputRtPackage::health`].
#[derive(Debug, Default)]
pub struct DeviceHealth {
    /// Datagrams sent.
    pub packets: AtomicU64,
    /// Bytes sent.
    pub bytes: AtomicU64,
    /// Device frames sent.
    pub frames: AtomicU64,
    /// Hard send errors.
    pub errors: AtomicU64,
    /// Would-block drops.
    pub eagain: AtomicU64,
    /// Late frame sends (more than one period).
    pub late: AtomicU64,
    /// Time of the last successful send (0 = never).
    pub last_send_ns: AtomicU64,
    /// OS error code of the last hard error (0 = none).
    pub last_errno: AtomicI32,
}

/// Jobs of the Output thread (04 §10.1, M0 subset).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Job {
    /// Latch and send a device frame.
    DeviceFrame {
        /// Device index.
        dev: u32,
    },
    /// Send a sync group's sync packet.
    Sync {
        /// Sync group index.
        group: u32,
    },
}

#[derive(Copy, Clone, Debug)]
struct Entry {
    at: MonoNs,
    seq: u64,
    job: Job,
}

impl Entry {
    fn key(&self) -> (MonoNs, u64) {
        (self.at, self.seq)
    }
}

/// Fixed-capacity min-heap of jobs ordered by `(time, insertion order)` (04 §10.1). Never
/// allocates after construction.
#[derive(Debug)]
pub struct TimerQueue {
    heap: Box<[Entry]>,
    len: usize,
    seq: u64,
}

impl TimerQueue {
    /// Queue with room for `capacity` jobs (allocates; non-RT).
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            heap: vec![
                Entry {
                    at: MonoNs::ZERO,
                    seq: 0,
                    job: Job::DeviceFrame { dev: 0 },
                };
                capacity.max(1)
            ]
            .into_boxed_slice(),
            len: 0,
            seq: 0,
        }
    }

    /// Jobs queued.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// True if empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Removes all jobs.
    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// Queues `job` at `at`. Returns false (and drops the job) if the queue is full.
    pub fn push(&mut self, at: MonoNs, job: Job) -> bool {
        if self.len >= self.heap.len() {
            return false;
        }
        self.seq += 1;
        let mut i = self.len;
        self.heap[i] = Entry {
            at,
            seq: self.seq,
            job,
        };
        self.len += 1;
        while i > 0 {
            let parent = (i - 1) / 2;
            if self.heap[i].key() < self.heap[parent].key() {
                self.heap.swap(i, parent);
                i = parent;
            } else {
                break;
            }
        }
        true
    }

    /// Time of the earliest job.
    #[must_use]
    pub fn peek_time(&self) -> Option<MonoNs> {
        (self.len > 0).then(|| self.heap[0].at)
    }

    /// Removes the earliest job if it is due at or before `limit`.
    pub fn pop_due(&mut self, limit: MonoNs) -> Option<(MonoNs, Job)> {
        if self.len == 0 || self.heap[0].at > limit {
            return None;
        }
        let top = self.heap[0];
        self.len -= 1;
        if self.len > 0 {
            self.heap[0] = self.heap[self.len];
            let mut i = 0;
            loop {
                let (l, r) = (2 * i + 1, 2 * i + 2);
                let mut m = i;
                if l < self.len && self.heap[l].key() < self.heap[m].key() {
                    m = l;
                }
                if r < self.len && self.heap[r].key() < self.heap[m].key() {
                    m = r;
                }
                if m == i {
                    break;
                }
                self.heap.swap(i, m);
                i = m;
            }
        }
        Some((top.at, top.job))
    }
}

/// Runtime state of one device (04 §10.1 `DeviceRt`).
#[derive(Debug)]
struct DeviceRt {
    plan: Arc<DevicePlan>,
    /// Index into the package's sockets (`None`: the socket could not be opened; disabled).
    socket: Option<usize>,
    /// Payload copy of the last latched frame.
    latch: Box<[u8]>,
    /// Mutable header copies.
    hdrs: Box<[u8]>,
    seq: SeqState,
    /// Own grid for FreeRun devices.
    free_grid: Option<FrameGrid>,
    /// Grid index of the next frame job.
    k: u64,
    /// Period (lateness accounting).
    period_ns: u64,
    sync_group: Option<usize>,
    /// Render frame latched last (stale detection).
    latched_frame: Option<FrameIndex>,
    /// Index of the device with the same carry key in the package this one was built
    /// against (a hint; verified at activation).
    carry_hint: Option<u32>,
    /// Runtime state (phase, latch, sequence numbers) was taken over at activation: keep the
    /// schedule phase instead of restarting the grid.
    carried: bool,
}

/// One sync group: devices that share a sync packet (04 §10.4).
#[derive(Debug)]
struct SyncRt {
    encoder: EncoderKind,
    template: Box<[u8]>,
    dest: SocketAddr,
    socket: usize,
    members: u32,
    done: u32,
    seq: u8,
    /// A sync job is queued.
    queued: bool,
}

/// Everything the Output thread needs for one plan, built off the RT path (04 §10.1
/// `OutputRtPackage`).
#[derive(Debug)]
pub struct OutputRtPackage {
    epoch: Epoch,
    plan: Arc<OutputPlan>,
    devices: Box<[DeviceRt]>,
    sockets: Box<[Arc<UdpSender>]>,
    socket_keys: Box<[SocketKey]>,
    syncs: Box<[SyncRt]>,
    queue: TimerQueue,
    /// Render grid for FrameLocked devices (aligned grid at `plan.render_hz`).
    grid: Option<FrameGrid>,
    health: Arc<[DeviceHealth]>,
    diagnostics: Vec<Diagnostic>,
    /// Encode-curve class per device for the emergency dim LUT (04 §10.5).
    dim_classes: DimClasses,
    /// Adaptive FrameLocked offset (01 §4.5), attached by the scheduler at activation.
    adaptive: Option<Arc<AdaptiveOffset>>,
}

/// What a later package build needs from the previous package (built on the Compiler, which
/// cannot keep the package itself once it has been handed to Output): its sockets, so they
/// are shared instead of re-opened (an Art-Net source keeps port 6454 across hot-swaps), and
/// its device keys, so carry-over hints can be precomputed (04 §10.7).
#[derive(Clone, Debug, Default)]
pub struct PackageMirror {
    sockets: Vec<(SocketKey, Arc<UdpSender>)>,
    device_keys: Vec<u64>,
    epoch: Epoch,
}

impl PackageMirror {
    /// Epoch of the mirrored package.
    #[must_use]
    pub fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// Number of devices of the mirrored package.
    #[must_use]
    pub fn devices(&self) -> usize {
        self.device_keys.len()
    }
}

/// Which socket a device uses.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SocketKey {
    /// Bound to `iface:6454` (04 §11.1).
    ArtNet(Option<IpAddr>, bool),
    /// Ephemeral (sACN, DDP, unicast); `bool` = IPv6.
    Udp(Option<IpAddr>, bool),
}

impl OutputRtPackage {
    /// Opens sockets and preallocates all per-device state for `plan` (non-RT). Devices whose
    /// socket cannot be opened are disabled and reported in [`Self::diagnostics`] (E0450).
    #[must_use]
    pub fn build(plan: Arc<OutputPlan>) -> Self {
        Self::build_with(plan, None)
    }

    /// Like [`Self::build`], against the previous package's [`PackageMirror`]: sockets with
    /// the same local binding are shared instead of re-opened, and every device records the
    /// index of its predecessor (same carry key) so that activation can take over sequence
    /// numbers, latch and schedule phase (04 §10.7). Runs on the Compiler thread.
    #[must_use]
    pub fn build_with(plan: Arc<OutputPlan>, prev: Option<&PackageMirror>) -> Self {
        let mut keys: Vec<SocketKey> = Vec::new();
        let mut sockets: Vec<Arc<UdpSender>> = Vec::new();
        let mut failed: Vec<SocketKey> = Vec::new();
        let mut diagnostics = Vec::new();
        let mut devices = Vec::with_capacity(plan.devices.len());
        let mut syncs: Vec<SyncRt> = Vec::new();
        let mut sync_keys: Vec<(Box<[u8]>, SocketAddr, usize, DeviceTimingRt)> = Vec::new();

        for dp in plan.devices.iter() {
            let v6 = dp.local.map_or(dp.dest.is_ipv6(), |l| l.is_ipv6());
            let key = match dp.protocol {
                EncoderKind::ArtNet(_) => SocketKey::ArtNet(dp.local, v6),
                _ => SocketKey::Udp(dp.local, v6),
            };
            let shared = prev.and_then(|m| {
                m.sockets
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, s)| Arc::clone(s))
            });
            let socket = if let Some(i) = keys.iter().position(|k| *k == key) {
                Some(i)
            } else if let Some(s) = shared {
                keys.push(key);
                sockets.push(s);
                Some(sockets.len() - 1)
            } else if failed.contains(&key) {
                None
            } else {
                let mut cfg = SocketConfig::ephemeral(dp.local);
                cfg.ipv6 = v6;
                if let SocketKey::ArtNet(..) = key {
                    cfg.port = artnet::PORT;
                    cfg.port_fallback = true;
                    cfg.reuse_addr = true;
                }
                match UdpSender::open(&cfg) {
                    Ok(s) => {
                        keys.push(key);
                        sockets.push(Arc::new(s));
                        Some(sockets.len() - 1)
                    }
                    Err(e) => {
                        diagnostics.push(
                            Diagnostic::error(
                                "E0450",
                                format!(
                                    "controller {:?}: cannot open a socket on {}: {e}; not sent",
                                    dp.name,
                                    dp.local.map_or_else(
                                        || "any interface".to_owned(),
                                        |l| l.to_string()
                                    )
                                ),
                            )
                            .with_target(format!("/stage/controllers/{}", dp.id))
                            .with_epoch(plan.epoch),
                        );
                        failed.push(key);
                        None
                    }
                }
            };
            let sync_group = match (&dp.sync_template, dp.sync_dest, socket) {
                (Some(t), Some(dest), Some(sock)) => {
                    let k = (t.clone(), dest, sock, dp.timing);
                    if let Some(g) = sync_keys.iter().position(|x| *x == k) {
                        syncs[g].members += 1;
                        Some(g)
                    } else {
                        sync_keys.push(k);
                        syncs.push(SyncRt {
                            encoder: dp.protocol.clone(),
                            template: t.clone(),
                            dest,
                            socket: sock,
                            members: 1,
                            done: 0,
                            seq: 0,
                            queued: false,
                        });
                        Some(syncs.len() - 1)
                    }
                }
                _ => None,
            };
            let (free_grid, period_ns) = match dp.timing {
                DeviceTimingRt::FreeRun { period_ns } => {
                    let hz = 1.0e9 / period_ns.max(1) as f64;
                    (FrameGrid::new(MonoNs::ZERO, hz).ok(), period_ns)
                }
                DeviceTimingRt::FrameLocked { .. } => {
                    let hz = f64::from(plan.render_hz);
                    let p = if hz.is_finite() && hz > 0.0 {
                        (1.0e9 / hz) as u64
                    } else {
                        (1.0e9 / FALLBACK_RENDER_HZ) as u64
                    };
                    (None, p)
                }
            };
            devices.push(DeviceRt {
                latch: dp.black.clone(),
                hdrs: dp.header_templates.clone(),
                seq: SeqState::new(usize::from(dp.seq_slots.max(1))),
                carry_hint: prev.and_then(|m| {
                    m.device_keys
                        .iter()
                        .position(|k| *k == dp.key)
                        .and_then(|i| u32::try_from(i).ok())
                }),
                plan: dp.clone(),
                socket,
                free_grid,
                k: 0,
                period_ns,
                sync_group,
                latched_frame: None,
                carried: false,
            });
        }
        let health: Arc<[DeviceHealth]> = (0..devices.len())
            .map(|_| DeviceHealth::default())
            .collect();
        let queue = TimerQueue::with_capacity(devices.len() + syncs.len() + 4);
        let grid = FrameGrid::aligned(f64::from(plan.render_hz))
            .or_else(|_| FrameGrid::aligned(FALLBACK_RENDER_HZ))
            .ok();
        let mut pkg = Self {
            grid,
            epoch: plan.epoch,
            dim_classes: DimClasses::for_plan(&plan),
            plan,
            devices: devices.into(),
            sockets: sockets.into(),
            socket_keys: keys.into(),
            syncs: syncs.into(),
            queue,
            health,
            diagnostics,
            adaptive: None,
        };
        pkg.check_send_buffers();
        pkg
    }

    /// Epoch of the plan.
    #[must_use]
    pub fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// The plan.
    #[must_use]
    pub fn plan(&self) -> &Arc<OutputPlan> {
        &self.plan
    }

    /// Per-device health counters (index = DeviceIdx), for Control's status/logging.
    #[must_use]
    pub fn health(&self) -> Arc<[DeviceHealth]> {
        self.health.clone()
    }

    /// Socket problems found while building (E0450).
    #[must_use]
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// The mirror a later [`Self::build_with`] needs (clones the socket `Arc`s).
    #[must_use]
    pub fn mirror(&self) -> PackageMirror {
        PackageMirror {
            sockets: self
                .socket_keys
                .iter()
                .cloned()
                .zip(self.sockets.iter().cloned())
                .collect(),
            device_keys: self.devices.iter().map(|d| d.plan.key).collect(),
            epoch: self.epoch,
        }
    }

    /// Takes over the runtime state of `old`, the package this one replaces, at activation
    /// (04 §10.7, Output thread, allocation-free):
    ///
    /// * devices with the same carry key keep their sequence numbers (matched per universe,
    ///   so receivers see no sequence discontinuity), their latch (if the payload length is
    ///   unchanged) and, with unchanged timing, their schedule phase;
    /// * sync groups with the same destination and template keep their sequence number;
    /// * when armed, sACN universes that disappear get one black frame and
    ///   [`SACN_TERMINATE_COUNT`] stream-terminated packets from the old package; removed
    ///   non-sACN devices get one black frame (`on_remove = black`, the 04 default).
    fn take_over(
        &mut self,
        old: &mut OutputRtPackage,
        now: MonoNs,
        armed: bool,
        counters: &OutputCounters,
    ) {
        for (n, d) in self.devices.iter_mut().enumerate() {
            let hinted = d
                .carry_hint
                .map(|h| h as usize)
                .filter(|&h| old.devices.get(h).is_some_and(|o| o.plan.key == d.plan.key));
            let Some(o) =
                hinted.or_else(|| old.devices.iter().position(|o| o.plan.key == d.plan.key))
            else {
                continue;
            };
            let Some(od) = old.devices.get(o) else {
                continue;
            };
            carry_seq(&od.plan, &od.seq, &d.plan, &mut d.seq);
            if od.latch.len() == d.latch.len() {
                d.latch.copy_from_slice(&od.latch);
                d.latched_frame = od.latched_frame;
            }
            if od.plan.timing == d.plan.timing {
                // `od.k` is the index *after* the old package's queued frame job, which is
                // discarded with the old queue: resume at that queued frame so a swap never
                // skips a device frame (M1d verification: one frame per device per swap was
                // lost under an edit storm).
                d.k = od.k.saturating_sub(1);
                d.free_grid = od.free_grid;
                d.carried = true;
            }
            if let (Some(nh), Some(oh)) = (self.health.get(n), old.health.get(o)) {
                carry_health(oh, nh);
            }
        }
        for s in &mut self.syncs {
            if let Some(os) = old
                .syncs
                .iter()
                .find(|os| os.dest == s.dest && os.template == s.template)
            {
                s.seq = os.seq;
                // The frame in progress: members already sent and a sync still queued in the
                // old package's queue (discarded at activation) carry over, so a swap never
                // drops an ArtSync / sACN sync packet.
                s.done = os.done.min(s.members);
                s.queued = os.queued;
            }
        }
        if !armed {
            return;
        }
        let OutputRtPackage {
            devices: old_devices,
            sockets: old_sockets,
            health: old_health,
            ..
        } = old;
        for (o, od) in old_devices.iter_mut().enumerate() {
            let Some(sock) = od.socket.and_then(|s| old_sockets.get(s)) else {
                continue;
            };
            let h = old_health.get(o);
            let successor = self.devices.iter().find(|d| d.plan.key == od.plan.key);
            let frame = od.latched_frame.unwrap_or_default();
            if successor.is_none() && !od.plan.is_sacn() {
                send_device(od, sock, true, frame, now, false, counters, h);
                continue;
            }
            if !od.plan.is_sacn() {
                continue;
            }
            for i in 0..od.plan.packets.len() {
                let universe = od.plan.packets[i].universe;
                let kept = successor
                    .is_some_and(|nd| nd.plan.packets.iter().any(|p| p.universe == universe));
                if kept {
                    continue;
                }
                send_packet(od, sock, i, true, frame, now, false, counters, h);
                for _ in 0..SACN_TERMINATE_COUNT {
                    send_packet(od, sock, i, true, frame, now, true, counters, h);
                }
            }
        }
    }

    /// Local addresses of the opened sockets (diagnostics, tests).
    #[must_use]
    pub fn socket_addrs(&self) -> Vec<SocketAddr> {
        self.sockets
            .iter()
            .filter_map(|s| s.local_addr().ok())
            .collect()
    }

    /// (Re)builds the job queue at activation time `now`.
    fn schedule_all(&mut self, now: MonoNs, grid: Option<&FrameGrid>) {
        self.queue.clear();
        for (g, s) in self.syncs.iter_mut().enumerate() {
            // Only a sync taken over from the previous package can be pending here.
            if s.queued {
                s.queued = self.queue.push(
                    now.add_ns(SYNC_GUARD_NS),
                    Job::Sync {
                        group: u32::try_from(g).unwrap_or(u32::MAX),
                    },
                );
            }
        }
        for (i, d) in self.devices.iter_mut().enumerate() {
            if d.socket.is_none() {
                continue;
            }
            if !d.carried {
                if let (DeviceTimingRt::FreeRun { period_ns }, Some(_)) =
                    (d.plan.timing, d.free_grid)
                {
                    let hz = 1.0e9 / period_ns.max(1) as f64;
                    d.free_grid = FrameGrid::new(now, hz).ok();
                }
                d.k = 0;
            }
            let adaptive = self.adaptive.as_deref();
            let at = if d.carried {
                resume_frame_time(d, grid, now, adaptive)
            } else {
                next_frame_time(d, grid, now, adaptive)
            };
            d.carried = false;
            let _ = self.queue.push(
                at,
                Job::DeviceFrame {
                    dev: u32::try_from(i).unwrap_or(u32::MAX),
                },
            );
        }
    }
}

/// Grid and send offset of device `d`: its own free-run grid, or the show grid plus the
/// FrameLocked offset. An `adaptive` FrameLocked device reads the shared adaptive offset
/// (01 §4.5, an atomic load) when one is installed and its static offset otherwise.
fn device_grid(
    d: &DeviceRt,
    grid: Option<&FrameGrid>,
    adaptive: Option<&AdaptiveOffset>,
) -> Option<(FrameGrid, u64)> {
    match (d.plan.timing, d.free_grid) {
        (DeviceTimingRt::FreeRun { .. }, Some(fg)) => Some((fg, 0)),
        (
            DeviceTimingRt::FrameLocked {
                offset_ns,
                adaptive: a,
            },
            _,
        ) => {
            let off = match (a, adaptive) {
                (true, Some(src)) => src.get(),
                _ => offset_ns,
            };
            grid.map(|g| (*g, off))
        }
        (DeviceTimingRt::FreeRun { .. }, None) => None,
    }
}

/// Send time of the frame a carried device resumes with after a swap: grid index `d.k` (the
/// frame the old package had queued), even if it is due already (it is sent in this wake),
/// unless it is more than one period late, in which case the grid catches up as usual. The
/// offset is the device's current one (adaptive FrameLocked devices included), exactly as
/// [`next_frame_time`] would use it.
fn resume_frame_time(
    d: &mut DeviceRt,
    grid: Option<&FrameGrid>,
    now: MonoNs,
    adaptive: Option<&AdaptiveOffset>,
) -> MonoNs {
    if let Some((g, offset)) = device_grid(d, grid, adaptive) {
        let at = g.deadline(FrameIndex(d.k)).add_ns(offset);
        if now.0.saturating_sub(at.0) <= d.period_ns {
            d.k = d.k.saturating_add(1);
            return at;
        }
    }
    next_frame_time(d, grid, now, adaptive)
}

/// Next frame-job time strictly after the previous one and not before `now - period` (late
/// wakes resync instead of bursting, 01 §4.3). Advances `d.k`.
fn next_frame_time(
    d: &mut DeviceRt,
    grid: Option<&FrameGrid>,
    now: MonoNs,
    adaptive: Option<&AdaptiveOffset>,
) -> MonoNs {
    let picked = device_grid(d, grid, adaptive);
    let Some((g, offset)) = picked else {
        // No valid grid (invalid rate): plain period from now.
        return now.add_ns(d.period_ns.max(1));
    };
    // First index whose send time is >= now.
    let base = MonoNs(now.0.saturating_sub(offset));
    let k_now = g.index_at_or_after(base).0;
    let k = k_now.max(d.k);
    d.k = k.saturating_add(1);
    g.deadline(FrameIndex(k)).add_ns(offset)
}

/// Output scheduler state (owned by the Output thread).
#[derive(Debug)]
pub struct OutputScheduler {
    bus: FrameBusReader,
    overrides: Arc<OutputOverrides>,
    counters: Arc<OutputCounters>,
    pkg: Option<Box<OutputRtPackage>>,
    pending: Option<Box<OutputRtPackage>>,
    /// Retired packages (dropped off the RT path by [`OutputScheduler::take_retired`] or at
    /// shutdown).
    retired: [Option<Box<OutputRtPackage>>; 4],
    grid: Option<FrameGrid>,
    spin: Duration,
    stop: Option<Arc<AtomicBool>>,
    was_armed: bool,
    shut_down: bool,
    /// Last epoch reported in `missing_packages`.
    missing_epoch: Epoch,
    /// Send-time overlays: stall fader, emergency dim, identify (04 §10.5, §10.8).
    fx: fx::FxState,
    /// Adaptive FrameLocked offset published by Control (01 §4.5).
    adaptive: Option<Arc<AdaptiveOffset>>,
}

impl OutputScheduler {
    /// New scheduler reading from `bus`.
    #[must_use]
    pub fn new(
        bus: FrameBusReader,
        overrides: Arc<OutputOverrides>,
        counters: Arc<OutputCounters>,
    ) -> Self {
        Self {
            bus,
            overrides,
            counters,
            pkg: None,
            pending: None,
            retired: [None, None, None, None],
            grid: None,
            spin: DEFAULT_SPIN_WINDOW,
            stop: None,
            was_armed: false,
            shut_down: false,
            missing_epoch: Epoch::BOOT,
            fx: fx::FxState::new(),
            adaptive: None,
        }
    }

    /// The adaptive FrameLocked offset (01 §4.5) that `FrameLocked { offset: Adaptive }`
    /// devices follow. Control updates it from Render frame times ([`OffsetEstimator`]);
    /// without it those devices use [`OffsetEstimator::MIN_NS`].
    ///
    /// [`OffsetEstimator`]: crate::overlay::OffsetEstimator
    /// [`OffsetEstimator::MIN_NS`]: crate::overlay::OffsetEstimator::MIN_NS
    #[must_use]
    pub fn with_adaptive_offset(mut self, offset: Arc<AdaptiveOffset>) -> Self {
        self.adaptive = Some(offset);
        self
    }

    /// Stop flag: once set, [`Self::run_once`] performs [`Self::shutdown`] and returns false.
    #[must_use]
    pub fn with_stop(mut self, stop: Arc<AtomicBool>) -> Self {
        self.stop = Some(stop);
        self
    }

    /// The render frame grid FrameLocked devices follow (default: the aligned grid at the
    /// plan's `render_hz`, which is what a Render thread using `FrameGrid::aligned` runs on).
    #[must_use]
    pub fn with_frame_grid(mut self, grid: FrameGrid) -> Self {
        self.grid = Some(grid);
        self
    }

    /// Spin window of the hybrid sleep (01 §4.4; 0 on power-constrained hosts).
    #[must_use]
    pub fn with_spin_window(mut self, spin: Duration) -> Self {
        self.spin = spin;
        self
    }

    /// Hands over a package built with [`OutputRtPackage::build`]. It becomes active on the
    /// first frame of its epoch (04 §10.7); a newer pending package replaces an older one.
    /// Call before the plan's first `FrameOut` is published (M0: before starting Render).
    pub fn install(&mut self, pkg: Box<OutputRtPackage>) {
        if let Some(old) = self.pending.replace(pkg) {
            retire(&mut self.retired, old, &self.counters);
        }
    }

    /// Epoch of the active package.
    #[must_use]
    pub fn active_epoch(&self) -> Option<Epoch> {
        self.pkg.as_ref().map(|p| p.epoch)
    }

    /// Per-device health of the active (else pending) package.
    #[must_use]
    pub fn health(&self) -> Option<Arc<[DeviceHealth]>> {
        self.pkg
            .as_ref()
            .or(self.pending.as_ref())
            .map(|p| p.health())
    }

    /// Takes retired packages so they are dropped off the RT thread (allocates the `Vec`;
    /// for the Output thread itself use [`OutputScheduler::drain_retired`]).
    pub fn take_retired(&mut self) -> Vec<Box<OutputRtPackage>> {
        self.retired.iter_mut().filter_map(Option::take).collect()
    }

    /// Hands each retired package to `sink` without allocating (RT-safe). If `sink` gives a
    /// package back (`Err`, e.g. its ring is full), that package stays parked here and draining
    /// stops, so nothing is dropped on the calling thread.
    pub fn drain_retired(
        &mut self,
        mut sink: impl FnMut(Box<OutputRtPackage>) -> Result<(), Box<OutputRtPackage>>,
    ) {
        for slot in &mut self.retired {
            if let Some(pkg) = slot.take()
                && let Err(pkg) = sink(pkg)
            {
                *slot = Some(pkg);
                return;
            }
        }
    }

    /// Sleeps until the next due job and runs all jobs due (device sends, sync). Returns false
    /// once `stop` has been observed and shutdown sends are complete. RT steady state.
    pub fn run_once<C: Clock + ?Sized>(&mut self, clock: &C) -> bool {
        if self.shut_down {
            return false;
        }
        if self
            .stop
            .as_ref()
            .is_some_and(|s| s.load(Ordering::Acquire))
        {
            self.shutdown(clock);
            return false;
        }
        let now = clock.now();
        let idle_until = now + MAX_IDLE;
        let wake = self
            .pkg
            .as_ref()
            .and_then(|p| p.queue.peek_time())
            .map_or(idle_until, |t| t.min(idle_until));
        if wake > now {
            clock.wait_until(wake, self.spin);
        }
        let now = clock.now();
        let mut ovr = self.overrides.load();

        // Frame read and package activation (04 §10.7: exactly on the first frame of its epoch).
        let fo_epoch = self.bus.latest().epoch;
        self.maybe_activate(fo_epoch, now, ovr.armed);

        // Disarm transition: sACN terminate ×3, others one black frame (04 §10.5).
        if self.was_armed && !ovr.armed {
            self.final_sends(now);
        }
        self.was_armed = ovr.armed;

        let Self {
            bus,
            counters,
            pkg,
            grid,
            fx,
            overrides,
            ..
        } = self;
        let Some(pkg) = pkg.as_mut() else {
            return true;
        };
        // Render stall policy and emergency dim (01 §16.1, 04 §10.5).
        fx.begin_wake(overrides, &mut ovr, now, &pkg.dim_classes);
        let fo: Option<&FrameOut> = if ovr.freeze { None } else { Some(bus.latest()) };
        let grid = grid.or(pkg.grid);
        let limit = now.add_ns(COALESCE_NS);
        while let Some((at, job)) = pkg.queue.pop_due(limit) {
            match job {
                Job::DeviceFrame { dev } => {
                    frame_job(
                        pkg,
                        dev as usize,
                        at,
                        fo,
                        &ovr,
                        now,
                        grid.as_ref(),
                        counters,
                        fx,
                    );
                }
                Job::Sync { group } => sync_job(pkg, group as usize, now, counters),
            }
        }
        true
    }

    fn maybe_activate(&mut self, fo_epoch: Epoch, now: MonoNs, armed: bool) {
        if self.pkg.as_ref().is_some_and(|p| p.epoch == fo_epoch) {
            return;
        }
        if self.pending.as_ref().is_some_and(|p| p.epoch == fo_epoch) {
            if let Some(mut new) = self.pending.take() {
                // Refcount bump only (no allocation); the package is dropped off the RT path.
                new.adaptive.clone_from(&self.adaptive);
                if let Some(old) = self.pkg.as_mut() {
                    new.take_over(old, now, armed, &self.counters);
                }
                let grid = self.grid.or(new.grid);
                new.schedule_all(now, grid.as_ref());
                self.counters
                    .active_epoch
                    .store(new.epoch.0, Ordering::Release);
                self.counters.activations.fetch_add(1, Ordering::Relaxed);
                if let Some(old) = self.pkg.replace(new) {
                    retire(&mut self.retired, old, &self.counters);
                }
            }
            return;
        }
        // A frame of an epoch without an installed package: the Compiler always ships the
        // package before the swap (04 §10.7), so this is a transient race (the package is
        // still in the ring) or an engine bug. Keep the current package: its frame jobs hold
        // their latch for frames of another epoch, so layouts never mismatch (01 S2).
        if fo_epoch != Epoch::BOOT
            && self.pkg.as_ref().is_none_or(|p| p.epoch < fo_epoch)
            && self.missing_epoch != fo_epoch
        {
            self.missing_epoch = fo_epoch;
            self.counters
                .missing_packages
                .fetch_add(1, Ordering::Relaxed);
            rt_log!(
                Warn,
                "output: no package installed yet for epoch {}; holding the previous one",
                fo_epoch.0
            );
        }
    }

    /// Sends one black frame to every device, then sACN stream-terminated ×3, then sync.
    fn final_sends(&mut self, now: MonoNs) {
        let Some(pkg) = self.pkg.as_mut() else {
            return;
        };
        let counters = &*self.counters;
        let OutputRtPackage {
            devices,
            sockets,
            syncs,
            health,
            ..
        } = &mut **pkg;
        for (i, d) in devices.iter_mut().enumerate() {
            let Some(sock) = d.socket.and_then(|s| sockets.get(s)) else {
                continue;
            };
            let h = health.get(i);
            let frame = d.latched_frame.unwrap_or_default();
            send_device(d, sock, true, frame, now, false, counters, h);
            if d.plan.is_sacn() {
                for _ in 0..SACN_TERMINATE_COUNT {
                    send_device(d, sock, true, frame, now, true, counters, h);
                }
            }
        }
        for s in syncs.iter_mut() {
            if let Some(sock) = sockets.get(s.socket) {
                send_sync(s, sock, counters);
            }
        }
    }

    /// Graceful shutdown: one black frame per device, then sACN stream-terminated ×3. Sends
    /// nothing when disarmed (disarmed means silent; the disarm already terminated streams).
    pub fn shutdown<C: Clock + ?Sized>(&mut self, clock: &C) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        if self.overrides.armed() {
            self.final_sends(clock.now());
        }
        self.was_armed = false;
    }
}

fn retire(
    slots: &mut [Option<Box<OutputRtPackage>>; 4],
    pkg: Box<OutputRtPackage>,
    counters: &OutputCounters,
) {
    if let Some(slot) = slots.iter_mut().find(|s| s.is_none()) {
        *slot = Some(pkg);
    } else {
        // More retirements than slots without a drain (the C30 ring and the Graveyard are
        // stalled): a bounded leak instead of dropping sockets and buffers on the Output thread
        // (01 §7.6 overflow policy).
        counters.leaked_retirements.fetch_add(1, Ordering::Relaxed);
        rt_log!(Error, "output: retirement slots full; leaking one package");
        #[allow(clippy::mem_forget)] // documented 01 §7.6 policy
        std::mem::forget(pkg);
    }
}

/// Copies sequence counters from `old` to `new` per universe (sACN, Art-Net) or per stream
/// (DDP: one counter), so a receiver sees continuous sequences across a hot-swap.
fn carry_seq(old: &DevicePlan, old_seq: &SeqState, new: &DevicePlan, new_seq: &mut SeqState) {
    for p in &*new.packets {
        let Some(q) = old.packets.iter().find(|q| q.universe == p.universe) else {
            continue;
        };
        if let (Some(&v), Some(dst)) = (
            old_seq.per_slot.get(usize::from(q.seq_slot)),
            new_seq.per_slot.get_mut(usize::from(p.seq_slot)),
        ) {
            *dst = v;
        }
    }
}

/// Copies the cumulative health counters of a carried device.
fn carry_health(old: &DeviceHealth, new: &DeviceHealth) {
    let copy = |a: &AtomicU64, b: &AtomicU64| b.store(a.load(Ordering::Relaxed), Ordering::Relaxed);
    copy(&old.packets, &new.packets);
    copy(&old.bytes, &new.bytes);
    copy(&old.frames, &new.frames);
    copy(&old.errors, &new.errors);
    copy(&old.eagain, &new.eagain);
    copy(&old.late, &new.late);
    copy(&old.last_send_ns, &new.last_send_ns);
    new.last_errno
        .store(old.last_errno.load(Ordering::Relaxed), Ordering::Relaxed);
}

#[allow(clippy::too_many_arguments)]
fn frame_job(
    pkg: &mut OutputRtPackage,
    dev: usize,
    at: MonoNs,
    fo: Option<&FrameOut>,
    ovr: &OverrideSnapshot,
    now: MonoNs,
    grid: Option<&FrameGrid>,
    counters: &OutputCounters,
    fx: &mut fx::FxState,
) {
    let epoch = pkg.epoch;
    let OutputRtPackage {
        devices,
        sockets,
        syncs,
        queue,
        health,
        dim_classes,
        adaptive,
        ..
    } = pkg;
    let Some(d) = devices.get_mut(dev) else {
        return;
    };
    let h = health.get(dev);
    // Schedule the next frame first (never skipped by an early return).
    let next = next_frame_time(d, grid, now, adaptive.as_deref());
    let _ = queue.push(
        next,
        Job::DeviceFrame {
            dev: u32::try_from(dev).unwrap_or(u32::MAX),
        },
    );
    let lateness = now.0.saturating_sub(at.0);
    counters
        .max_lateness_ns
        .fetch_max(lateness, Ordering::Relaxed);
    if lateness > d.period_ns {
        counters.late.fetch_add(1, Ordering::Relaxed);
        if let Some(h) = h {
            h.late.fetch_add(1, Ordering::Relaxed);
        }
    }
    if !ovr.armed {
        return;
    }
    let Some(sock) = d.socket.and_then(|s| sockets.get(s)) else {
        return;
    };

    // Latch (04 §7.2). Blackout and a zero emergency dim send the black template; a black
    // content frame (no show yet) still carries identify overlays.
    let black = ovr.blackout || fx.scale() <= 0.0;
    let mut content_black = false;
    if let Some(fo) = fo {
        if fo.flags.contains(FrameFlags::BLACK) {
            content_black = true;
        } else if fo.epoch == epoch && fo.encoded.plan_epoch == epoch {
            let r: Range<usize> = d.plan.payload.start as usize..d.plan.payload.end as usize;
            if let Some(src) = fo.encoded.arena.get(r) {
                d.latch.copy_from_slice(src);
                if matches!(d.plan.timing, DeviceTimingRt::FrameLocked { .. })
                    && d.latched_frame == Some(fo.frame)
                {
                    counters.stale_frames.fetch_add(1, Ordering::Relaxed);
                }
                d.latched_frame = Some(fo.frame);
            }
        }
        // Frames of another epoch: hold the previous latch.
    }
    let frame = d.latched_frame.unwrap_or_default();
    match (black, fx.device(dim_classes, dev, d, now)) {
        (false, Some(dfx)) => {
            fx::send_device_fx(d, sock, frame, now, content_black, counters, h, dfx);
        }
        _ => send_device(
            d,
            sock,
            black || content_black,
            frame,
            now,
            false,
            counters,
            h,
        ),
    }
    counters.device_frames.fetch_add(1, Ordering::Relaxed);
    if let Some(h) = h {
        h.frames.fetch_add(1, Ordering::Relaxed);
    }
    if let Some(g) = d.sync_group.and_then(|g| syncs.get_mut(g).map(|s| (g, s))) {
        let (gi, s) = g;
        s.done += 1;
        if s.done >= s.members && !s.queued {
            s.done = 0;
            s.queued = queue.push(
                now.add_ns(SYNC_GUARD_NS),
                Job::Sync {
                    group: u32::try_from(gi).unwrap_or(u32::MAX),
                },
            );
        }
    }
}

fn sync_job(pkg: &mut OutputRtPackage, group: usize, _now: MonoNs, counters: &OutputCounters) {
    let OutputRtPackage { sockets, syncs, .. } = pkg;
    let Some(s) = syncs.get_mut(group) else {
        return;
    };
    s.queued = false;
    if let Some(sock) = sockets.get(s.socket) {
        send_sync(s, sock, counters);
    }
}

fn send_sync(s: &mut SyncRt, sock: &UdpSender, counters: &OutputCounters) {
    s.encoder.patch_sync(&mut s.template, &mut s.seq);
    let d = [Datagram {
        dest: s.dest,
        header: &s.template,
        payload: &[],
    }];
    send_all(sock, &d, counters, None);
}

const EMPTY_DATAGRAM: Datagram<'static> = Datagram {
    dest: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)),
    header: &[],
    payload: &[],
};

/// Patches and sends every packet of a device frame from the latch (or the black template).
#[allow(clippy::too_many_arguments)]
fn send_device(
    d: &mut DeviceRt,
    sock: &UdpSender,
    black: bool,
    frame: FrameIndex,
    now: MonoNs,
    terminating: bool,
    counters: &OutputCounters,
    health: Option<&DeviceHealth>,
) {
    let cx = SendCtx {
        frame,
        now,
        terminating,
    };
    let plan = &*d.plan;
    let payload: &[u8] = if black { &plan.black } else { &d.latch };
    let n = plan.packets.len();
    let mut i = 0;
    while i < n {
        let end = (i + BATCH_MAX).min(n);
        for p in &plan.packets[i..end] {
            if let Some(h) = d.hdrs.get_mut(p.hdr.start as usize..p.hdr.end as usize) {
                plan.protocol.patch(h, p, &mut d.seq, &cx);
            }
        }
        let mut dg = [EMPTY_DATAGRAM; BATCH_MAX];
        let mut m = 0;
        for (j, p) in plan.packets[i..end].iter().enumerate() {
            let (Some(header), Some(body)) = (
                d.hdrs.get(p.hdr.start as usize..p.hdr.end as usize),
                payload.get(p.payload.start as usize..p.payload.end as usize),
            ) else {
                continue;
            };
            dg[m] = Datagram {
                dest: plan.packet_dest(i + j),
                header,
                payload: body,
            };
            m += 1;
        }
        send_all(sock, &dg[..m], counters, health);
        i = end;
    }
    if let Some(h) = health {
        h.last_send_ns.store(now.0, Ordering::Relaxed);
    }
}

/// Patches and sends packet `i` of a device frame alone (hot-swap termination of a removed
/// universe).
#[allow(clippy::too_many_arguments)]
fn send_packet(
    d: &mut DeviceRt,
    sock: &UdpSender,
    i: usize,
    black: bool,
    frame: FrameIndex,
    now: MonoNs,
    terminating: bool,
    counters: &OutputCounters,
    health: Option<&DeviceHealth>,
) {
    let cx = SendCtx {
        frame,
        now,
        terminating,
    };
    let plan = &*d.plan;
    let Some(p) = plan.packets.get(i) else {
        return;
    };
    let payload: &[u8] = if black { &plan.black } else { &d.latch };
    let hdr = p.hdr.start as usize..p.hdr.end as usize;
    if let Some(h) = d.hdrs.get_mut(hdr.clone()) {
        plan.protocol.patch(h, p, &mut d.seq, &cx);
    }
    let (Some(header), Some(body)) = (
        d.hdrs.get(hdr),
        payload.get(p.payload.start as usize..p.payload.end as usize),
    ) else {
        return;
    };
    let dg = [Datagram {
        dest: plan.packet_dest(i),
        header,
        payload: body,
    }];
    send_all(sock, &dg, counters, health);
}

/// Sends `dg` completely: hard errors skip one datagram, would-block drops the rest.
fn send_all(
    sock: &UdpSender,
    dg: &[Datagram<'_>],
    counters: &OutputCounters,
    health: Option<&DeviceHealth>,
) {
    let mut s = 0;
    while s < dg.len() {
        match sock.send_batch(&dg[s..]) {
            Ok(0) => {
                let left = (dg.len() - s) as u64;
                counters.eagain.fetch_add(left, Ordering::Relaxed);
                if let Some(h) = health {
                    h.eagain.fetch_add(left, Ordering::Relaxed);
                }
                return;
            }
            Ok(k) => {
                let bytes: usize = dg[s..s + k].iter().map(Datagram::len).sum();
                counters.packets.fetch_add(k as u64, Ordering::Relaxed);
                counters.bytes.fetch_add(bytes as u64, Ordering::Relaxed);
                if let Some(h) = health {
                    h.packets.fetch_add(k as u64, Ordering::Relaxed);
                    h.bytes.fetch_add(bytes as u64, Ordering::Relaxed);
                }
                s += k;
            }
            Err(e) => {
                counters.errors.fetch_add(1, Ordering::Relaxed);
                if let Some(h) = health {
                    h.errors.fetch_add(1, Ordering::Relaxed);
                    h.last_errno
                        .store(e.raw_os_error().unwrap_or(-1), Ordering::Relaxed);
                }
                s += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn timer_queue_orders_by_time_then_insertion() {
        let mut q = TimerQueue::with_capacity(4);
        assert!(q.push(MonoNs(30), Job::DeviceFrame { dev: 0 }));
        assert!(q.push(MonoNs(10), Job::Sync { group: 1 }));
        assert!(q.push(MonoNs(10), Job::DeviceFrame { dev: 2 }));
        assert!(q.push(MonoNs(20), Job::DeviceFrame { dev: 3 }));
        assert!(!q.push(MonoNs(5), Job::DeviceFrame { dev: 4 }), "full");
        assert_eq!(q.peek_time(), Some(MonoNs(10)));
        assert_eq!(q.pop_due(MonoNs(9)), None);
        assert_eq!(
            q.pop_due(MonoNs(100)),
            Some((MonoNs(10), Job::Sync { group: 1 }))
        );
        assert_eq!(
            q.pop_due(MonoNs(100)),
            Some((MonoNs(10), Job::DeviceFrame { dev: 2 }))
        );
        assert_eq!(q.len(), 2);
        q.clear();
        assert!(q.is_empty());
        assert_eq!(q.peek_time(), None);
    }

    proptest! {
        #[test]
        fn timer_queue_matches_sorted_reference(times in proptest::collection::vec(0u64..50, 0..64)) {
            let mut q = TimerQueue::with_capacity(64);
            let mut reference = Vec::new();
            for (i, t) in times.iter().enumerate() {
                let dev = u32::try_from(i).unwrap_or(u32::MAX);
                let pushed = q.push(MonoNs(*t), Job::DeviceFrame { dev });
                prop_assert!(pushed);
                reference.push((*t, dev));
            }
            // Stable sort = (time, insertion order).
            reference.sort_by_key(|&(t, _)| t);
            for (t, dev) in reference {
                let want = Some((MonoNs(t), Job::DeviceFrame { dev }));
                prop_assert_eq!(q.pop_due(MonoNs(u64::MAX)), want);
            }
            prop_assert!(q.is_empty());
        }
    }

    #[test]
    fn counters_track_max_lateness() {
        let c = OutputCounters::default();
        c.max_lateness_ns.fetch_max(7, Ordering::Relaxed);
        c.max_lateness_ns.fetch_max(3, Ordering::Relaxed);
        assert_eq!(c.take_max_lateness_ns(), 7);
        assert_eq!(c.take_max_lateness_ns(), 0);
    }
}
