//! `preview_bus` (01 §9 C9, §10.8 "Production"), M1a owner key **api**.
//!
//! Render fills only taps that have subscribers (atomic bitmask [`PreviewTaps`]) into
//! preallocated [`PreviewFrame`]s exchanged through one triple buffer per tap
//! ([`PreviewInput::write`]: no allocation, no lock, never blocks). The Preview thread
//! ([`PreviewThread`]) reads the latest frame of each tap, converts it (linear → sRGB8 LUT and
//! the other formats), encodes LXB1 (raw / lz4 / delta+lz4, keyframes per 01 §10.8) and pushes
//! [`lux_api::StreamFrame`]s into each subscribing connection's sink at the stream's own rate.
//! A full sink drops the frame and forces the next one to be a keyframe, so a slow client
//! never stalls the thread or other clients.
//!
//! `node_tap` streams (01-10, 07 R14) use the [`PreviewTap::Node`] slots: Render copies each
//! subscribed tap's materialized node output into its slot (see
//! [`crate::node_tap::fill_node_taps`]), tagged with the slot binding's generation so frames
//! of a reused slot never reach a new stream; the Preview thread rasterizes frame taps into
//! front-view thumbnails ([`ThumbGeometry`], sent by Control per stage change through
//! [`PreviewCmd::Geometry`]) or sends scalar taps as one `RgbaF32` texel, as kind-3 LXB1
//! keyframes.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering, fence};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError};
use lux_api::StreamFrame;
use lux_api::control::StreamSink;
use lux_api::proto::{NodeTapStall, NodeTapStallCause, PixelsStreamParams};
use lux_api::stream::pixels::{
    PixelEncoder, PixelEncoderConfig, PixelFormat, PixelTap, PixelsSubHeader, convert,
    convert_layout,
};
use lux_commands::ClientId;
use lux_core::id::TrackId;
use lux_core::{Epoch, FrameIndex, MonoNs};

use crate::node_tap::{
    NodeTapView, ThumbGeometry, Thumbnailer, encode_node_frame, encode_node_payload, geometry_for,
};

/// Track taps with their own buffer (`Track(i)` for `i < TRACK_SLOTS`).
pub const TRACK_SLOTS: u16 = 8;
/// `node_tap` preview slots (`Node(i)` for `i < NODE_SLOTS`, 01-10). A slot is bound to one
/// `(graph, node, port)` by Control ([`crate::node_tap::NodeTapRegistry`]); the compile
/// materializes that output and Render copies it with [`crate::node_tap::fill_node_taps`].
/// The pool is shared by every session, each holding at most
/// [`crate::node_tap::TAPS_PER_SESSION_INSTANCE`] per graph instance (M1c-C1 X7: two Studios
/// get their full budget each).
pub const NODE_SLOTS: u16 = 16;

/// Tap selector (01 §10.8 pixels payload `tap`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PreviewTap {
    /// Master frame, linear.
    Master,
    /// Post-pipeline wire values.
    Wire,
    /// One mixer track's output (track index in the epoch's mixer program).
    Track(u16),
    /// Emitted light after the colour pipeline (07 R4).
    OutputLight,
    /// A `node_tap` preview slot (01-10).
    Node(u16),
}

impl PreviewTap {
    /// Bit in [`PreviewTaps`] (tracks share bits modulo 37 above the fixed taps; node slots have
    /// bits 40..64, one per slot).
    #[must_use]
    pub const fn bit(self) -> u64 {
        match self {
            Self::Master => 1,
            Self::Wire => 1 << 1,
            Self::OutputLight => 1 << 2,
            Self::Track(i) => 1 << (3 + (i as u64 % 37)),
            Self::Node(i) => 1 << (40 + (i as u64 % 24)),
        }
    }

    /// The tap of a `pixels` stream.
    #[must_use]
    pub fn of(p: &PixelsStreamParams) -> Self {
        match p.tap {
            PixelTap::Master => Self::Master,
            PixelTap::Wire => Self::Wire,
            PixelTap::Track => Self::Track(p.track.unwrap_or(0)),
            PixelTap::OutputLight => Self::OutputLight,
        }
    }

    const fn wire_tap(self) -> PixelTap {
        match self {
            Self::Master => PixelTap::Master,
            Self::Wire => PixelTap::Wire,
            Self::Track(_) => PixelTap::Track,
            // Node taps travel on `node_tap` streams; the pixels header only needs a tag.
            Self::OutputLight | Self::Node(_) => PixelTap::OutputLight,
        }
    }

    fn all() -> impl Iterator<Item = Self> {
        [Self::Master, Self::Wire, Self::OutputLight]
            .into_iter()
            .chain((0..TRACK_SLOTS).map(Self::Track))
            .chain((0..NODE_SLOTS).map(Self::Node))
    }
}

/// Subscriber bitmask written by the Preview thread, read by Render each tick (Relaxed), and
/// the track each `Track(i)` slot is bound to (E7, 07 §12.3).
#[derive(Debug, Default)]
pub struct PreviewTaps {
    mask: AtomicU64,
    /// Fastest rate of the `Master` pixel streams, mHz (0: none). Render copies the master
    /// into the bus only as often as the fastest stream sends ([`PreviewTaps::master_due`]).
    master_mhz: AtomicU32,
    /// What the `Master` streams want packed on the GPU ([`PackRequest`]; Preview thread
    /// writes, Render reads).
    pack: PackCell,
    tracks: [TrackCell; TRACK_SLOTS as usize],
    /// Per node slot: frames Render copied with no value ([`PreviewInput::note_empty`]).
    node_empty: [AtomicU64; NODE_SLOTS as usize],
    /// Per `node_tap` stream: what it sent and why it did not (Preview thread writes, Control
    /// reads; Render never takes this lock).
    node_health: Mutex<Vec<NodeStreamHealth>>,
    /// `Master` frames the Preview thread sent as packed on the GPU, forwarded as is.
    master_packed: AtomicU64,
    /// `Master` frames the Preview thread converted from the f32 master itself.
    master_converted: AtomicU64,
}

/// How long a `node_tap` stream may send nothing before it is reported as stalled.
pub const NODE_STALL: Duration = Duration::from_secs(1);

/// Frames a `node_tap` stream did not send, by cause (01-10). Each is a fault: a stream whose
/// frames are all dropped is a frozen preview.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct NodeTapDrops {
    /// The slot held frames of another binding generation.
    pub generation: u64,
    /// Render copied no value (`len` 0).
    pub empty: u64,
    /// No thumbnail geometry with the frame's pixel count.
    pub no_geometry: u64,
    /// The value did not fit the view or did not encode.
    pub encode: u64,
}

impl NodeTapDrops {
    /// Sum of every cause.
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.generation + self.empty + self.no_geometry + self.encode
    }

    fn add(&mut self, cause: NodeTapStallCause) {
        match cause {
            NodeTapStallCause::Generation => self.generation += 1,
            NodeTapStallCause::Empty => self.empty += 1,
            NodeTapStallCause::NoGeometry => self.no_geometry += 1,
            NodeTapStallCause::Encode => self.encode += 1,
            NodeTapStallCause::Stale => {}
        }
    }
}

/// One `node_tap` stream as the Preview thread served it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeStreamHealth {
    /// Client.
    pub client: ClientId,
    /// Stream id.
    pub stream_id: u16,
    /// Preview slot.
    pub slot: u16,
    /// Frames sent.
    pub sent: u64,
    /// Frames not sent, by cause.
    pub drops: NodeTapDrops,
    /// Sending nothing for [`NODE_STALL`] or longer: why, and since when.
    pub stall: Option<NodeTapStall>,
}

/// The `node_tap` side of the preview bus ([`PreviewTaps::health`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreviewHealth {
    /// Open `node_tap` streams.
    pub streams: Vec<NodeStreamHealth>,
    /// Per node slot, frames Render copied with no value.
    pub empty_writes: Vec<u64>,
    /// `Master` pixels frames sent as packed on the GPU (forwarded as is).
    pub master_packed: u64,
    /// `Master` pixels frames the Preview thread converted from the f32 master.
    pub master_converted: u64,
}

impl PreviewHealth {
    /// Frames lost to any cause: Render's empty copies and every stream's drops.
    #[must_use]
    pub fn faults(&self) -> u64 {
        self.empty_writes.iter().sum::<u64>()
            + self.streams.iter().map(|s| s.drops.total()).sum::<u64>()
    }

    /// The streams stalled right now.
    pub fn stalls(&self) -> impl Iterator<Item = &NodeTapStall> {
        self.streams.iter().filter_map(|s| s.stall.as_ref())
    }
}

/// The wire layout every `Master` pixels stream asks for, when they all ask for the same one
/// in a format the GPU packs (`rgb8` / `rgb565`): Render then packs the master on the GPU in
/// that layout ([`crate::preview_pack`]) instead of copying the f32 master into the bus.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PackRequest {
    /// Format (`Rgb8` or `Rgb565`).
    pub format: PixelFormat,
    /// `[first, end)` PixelTable window as the stream asked (`[0, u32::MAX)`: all).
    pub range: [u32; 2],
    /// Every `decimate`-th pixel.
    pub decimate: u16,
}

impl PackRequest {
    /// The sub-header of a master of `pixels` pixels packed as requested (what the CPU
    /// encoder's [`convert`] produces for the same stream).
    #[must_use]
    pub fn layout(&self, pixels: u32) -> PixelsSubHeader {
        let [first, end] = window(pixels, Some(self.range));
        convert_layout(
            pixels,
            first,
            end,
            self.decimate,
            self.format,
            PixelTap::Master,
        )
    }
}

/// A stream's `[first, end)` window of `n` pixels (`range` clamped as the Preview thread
/// always has).
fn window(n: u32, range: Option<[u32; 2]>) -> [u32; 2] {
    range.map_or([0, n], |[a, b]| [a.min(n), b.min(n).max(a.min(n))])
}

/// Seqlock over a [`PackRequest`] (single writer: the Preview thread).
#[derive(Debug, Default)]
struct PackCell {
    seq: AtomicU32,
    /// 0: none; else the format byte.
    format: AtomicU32,
    first: AtomicU32,
    end: AtomicU32,
    decimate: AtomicU32,
}

/// One `Track(i)` binding: a seqlock over the track id (ULID halves) and the binding
/// generation. Single writer (the Preview thread), lock-free readers (Render).
#[derive(Debug, Default)]
struct TrackCell {
    seq: AtomicU32,
    hi: AtomicU64,
    lo: AtomicU64,
    generation: AtomicU32,
}

/// What a `Track(i)` slot shows: a track of the document and the generation of the binding
/// (frames written for an older generation never reach a stream of a newer one).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TrackBinding {
    /// Track.
    pub track: TrackId,
    /// Binding generation (≥ 1).
    pub generation: u32,
}

impl PreviewTaps {
    /// Current mask.
    #[must_use]
    pub fn load(&self) -> u64 {
        self.mask.load(Ordering::Relaxed)
    }

    /// Replace the mask.
    pub fn store(&self, mask: u64) {
        self.mask.store(mask, Ordering::Relaxed);
    }

    /// Binds track slot `slot` (Preview thread only: single writer).
    pub fn bind_track(&self, slot: u16, binding: TrackBinding) {
        let Some(c) = self.tracks.get(usize::from(slot)) else {
            return;
        };
        let raw = binding.track.to_u128();
        let s = c.seq.load(Ordering::Relaxed);
        c.seq.store(s.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        let half = |v: u128| u64::try_from(v & u128::from(u64::MAX)).unwrap_or(0);
        c.hi.store(half(raw >> 64), Ordering::Relaxed);
        c.lo.store(half(raw), Ordering::Relaxed);
        c.generation.store(binding.generation, Ordering::Relaxed);
        c.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    /// The binding of track slot `slot` (`None`: never bound, or being rebound right now).
    /// Real-time safe: a few atomic loads.
    #[must_use]
    pub fn track(&self, slot: u16) -> Option<TrackBinding> {
        let c = self.tracks.get(usize::from(slot))?;
        let s1 = c.seq.load(Ordering::Acquire);
        if s1 % 2 == 1 {
            return None;
        }
        let hi = c.hi.load(Ordering::Relaxed);
        let lo = c.lo.load(Ordering::Relaxed);
        let generation = c.generation.load(Ordering::Relaxed);
        fence(Ordering::Acquire);
        if c.seq.load(Ordering::Relaxed) != s1 || generation == 0 {
            return None;
        }
        Some(TrackBinding {
            track: TrackId::from_u128((u128::from(hi) << 64) | u128::from(lo)),
            generation,
        })
    }

    /// `true` if `tap` has subscribers.
    #[must_use]
    pub fn wants(&self, tap: PreviewTap) -> bool {
        self.load() & tap.bit() != 0
    }

    /// What the `node_tap` streams sent and why they did not (Control, run reports). Not for
    /// Render (takes a lock).
    #[must_use]
    pub fn health(&self) -> PreviewHealth {
        let streams = self
            .node_health
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        PreviewHealth {
            streams,
            empty_writes: self
                .node_empty
                .iter()
                .map(|c| c.load(Ordering::Relaxed))
                .collect(),
            master_packed: self.master_packed.load(Ordering::Relaxed),
            master_converted: self.master_converted.load(Ordering::Relaxed),
        }
    }

    fn set_node_health(&self, streams: Vec<NodeStreamHealth>) {
        *self
            .node_health
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = streams;
    }

    /// Records what the `Master` streams want packed (Preview thread only: single writer).
    pub fn store_pack(&self, req: Option<PackRequest>) {
        let c = &self.pack;
        let s = c.seq.load(Ordering::Relaxed);
        c.seq.store(s.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        match req {
            Some(r) => {
                c.format.store(u32::from(r.format as u8), Ordering::Relaxed);
                c.first.store(r.range[0], Ordering::Relaxed);
                c.end.store(r.range[1], Ordering::Relaxed);
                c.decimate.store(u32::from(r.decimate), Ordering::Relaxed);
            }
            None => c.format.store(0, Ordering::Relaxed),
        }
        c.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    /// What the `Master` streams want packed (`None`: nothing, or being rewritten right now).
    /// Real-time safe: a few atomic loads.
    #[must_use]
    pub fn pack(&self) -> Option<PackRequest> {
        let c = &self.pack;
        let s1 = c.seq.load(Ordering::Acquire);
        if s1 % 2 == 1 {
            return None;
        }
        let format = c.format.load(Ordering::Relaxed);
        let first = c.first.load(Ordering::Relaxed);
        let end = c.end.load(Ordering::Relaxed);
        let decimate = c.decimate.load(Ordering::Relaxed);
        fence(Ordering::Acquire);
        if c.seq.load(Ordering::Relaxed) != s1 {
            return None;
        }
        let format = PixelFormat::from_u8(u8::try_from(format).ok()?)?;
        Some(PackRequest {
            format,
            range: [first, end],
            decimate: u16::try_from(decimate).unwrap_or(u16::MAX).max(1),
        })
    }

    /// Records the fastest `Master` stream rate (Preview thread; 0 or less: none).
    pub fn store_master_rate(&self, hz: f32) {
        let mhz = if hz.is_finite() && hz > 0.0 {
            // Bounded by the stream rate limit (240 Hz); the cast cannot truncate.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let v = (f64::from(hz) * 1000.0).round().min(f64::from(u32::MAX)) as u32;
            v
        } else {
            0
        };
        self.master_mhz.store(mhz, Ordering::Relaxed);
    }

    /// Render ticks per `Master` preview frame at `render_hz`: the largest whole number of
    /// ticks that is no longer than the fastest stream's period (never fewer frames than a
    /// stream sends; 1 when no rate is known). Real-time safe.
    #[must_use]
    pub fn master_every(&self, render_hz: f32) -> u64 {
        let mhz = self.master_mhz.load(Ordering::Relaxed);
        if mhz == 0 || !(render_hz.is_finite() && render_hz > 0.0) {
            return 1;
        }
        let ratio = f64::from(render_hz) * 1000.0 / f64::from(mhz);
        // Within 1 % of a whole number counts as it (59.94 Hz render, 30 Hz stream: 2).
        let ticks = (ratio * 1.01).floor();
        // `ticks` is a small positive whole number (≤ 240 Hz / 0.1 Hz).
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let every = ticks.clamp(1.0, 4096.0) as u64;
        every
    }

    /// `true` if the master has subscribers and frame `frame` is one whose master the
    /// fastest `Master` stream can send at `render_hz` (every [`master_every`] ticks): Render
    /// copies (and, on the GPU colour path, downloads) the master only then. Real-time safe.
    ///
    /// [`master_every`]: Self::master_every
    #[must_use]
    pub fn master_due(&self, frame: FrameIndex, render_hz: f32) -> bool {
        self.wants(PreviewTap::Master) && frame.0.is_multiple_of(self.master_every(render_hz))
    }
}

/// One preview frame, preallocated at max pixel count for the epoch.
#[derive(Clone, Debug)]
pub struct PreviewFrame {
    /// Epoch.
    pub epoch: Epoch,
    /// Frame.
    pub frame: FrameIndex,
    /// Frame time.
    pub frame_time: MonoNs,
    /// Tap.
    pub tap: PreviewTap,
    /// Valid pixels.
    pub len: u32,
    /// Output frozen / blacked out (LXB1 flag bit4).
    pub frozen: bool,
    /// `node_tap` and track slots: generation of the binding that wrote the frame (the
    /// Preview thread drops frames of a previous owner of a reused slot); 0 for the other
    /// taps.
    pub node_generation: u32,
    /// `node_tap` slots: the frame holds one control value (`rgba[0]`) instead of pixels.
    pub node_scalar: bool,
    /// Linear RGBW per pixel (PixelTable order).
    pub rgba: Box<[[f32; 4]]>,
    /// `Master` on the GPU backend: wire bytes packed on the GPU ([`crate::preview_pack`]),
    /// described by this sub-header (`None`: `rgba` holds the frame). The Preview thread
    /// forwards them to the streams whose layout they match, without converting.
    pub packed_sub: Option<PixelsSubHeader>,
    /// Pixel count of the master that `packed` was packed from.
    pub packed_of: u32,
    /// Packed bytes (`packed_sub.data_len()` valid); preallocated for the `Master` tap only.
    pub packed: Box<[u8]>,
}

impl PreviewFrame {
    /// Preallocate for `capacity` pixels.
    #[must_use]
    pub fn with_capacity(tap: PreviewTap, capacity: usize) -> Self {
        Self {
            epoch: Epoch::default(),
            frame: FrameIndex::default(),
            frame_time: MonoNs::default(),
            tap,
            len: 0,
            frozen: false,
            node_generation: 0,
            node_scalar: false,
            rgba: vec![[0.0; 4]; capacity].into_boxed_slice(),
            packed_sub: None,
            packed_of: 0,
            // rgb8, the widest packed format.
            packed: if tap == PreviewTap::Master {
                vec![0u8; capacity.saturating_mul(3)].into_boxed_slice()
            } else {
                Box::default()
            },
        }
    }

    /// The packed bytes (empty when `rgba` holds the frame).
    #[must_use]
    pub fn packed_bytes(&self) -> &[u8] {
        self.packed_sub.map_or(&[][..], |s| {
            &self.packed[..s.data_len().min(self.packed.len())]
        })
    }

    /// The valid pixels.
    #[must_use]
    pub fn pixels(&self) -> &[[f32; 4]] {
        &self.rgba[..(self.len as usize).min(self.rgba.len())]
    }
}

/// Render's end of the bus.
pub struct PreviewInput {
    slots: Vec<(PreviewTap, triple_buffer::Input<PreviewFrame>)>,
    taps: Arc<PreviewTaps>,
    capacity: usize,
}

impl std::fmt::Debug for PreviewInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewInput")
            .field("taps", &self.taps.load())
            .finish_non_exhaustive()
    }
}

impl PreviewInput {
    /// Pixel capacity of every frame of this bus.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// `true` if `tap` has subscribers (Render skips the copy otherwise).
    #[must_use]
    pub fn wants(&self, tap: PreviewTap) -> bool {
        self.taps.wants(tap)
    }

    /// [`PreviewTaps::master_due`]: the master preview is copied on frame `frame` at
    /// `render_hz`. Real-time safe.
    #[must_use]
    pub fn master_due(&self, frame: FrameIndex, render_hz: f32) -> bool {
        self.taps.master_due(frame, render_hz)
    }

    /// [`PreviewTaps::pack`]. Real-time safe.
    #[must_use]
    pub fn pack_request(&self) -> Option<PackRequest> {
        self.taps.pack()
    }

    /// Publishes a `Master` frame packed on the GPU (`sub` describes `bytes`, packed from a
    /// master of `pixels` pixels) if the master has subscribers. Real-time safe: a bounded
    /// copy into the preallocated frame. Returns `false` when skipped (no subscriber, or
    /// larger than the frame's capacity).
    pub fn write_packed(
        &mut self,
        stamp: (Epoch, FrameIndex, MonoNs),
        pixels: u32,
        sub: PixelsSubHeader,
        bytes: &[u8],
    ) -> bool {
        let n = sub.data_len();
        if bytes.len() < n {
            return false;
        }
        let mut fits = true;
        let wrote = self.write(PreviewTap::Master, |f| {
            let (epoch, frame, frame_time) = stamp;
            f.epoch = epoch;
            f.frame = frame;
            f.frame_time = frame_time;
            f.frozen = false;
            f.len = 0;
            match f.packed.get_mut(..n) {
                Some(dst) => {
                    dst.copy_from_slice(&bytes[..n]);
                    f.packed_sub = Some(sub);
                    f.packed_of = pixels;
                }
                None => {
                    fits = false;
                    f.packed_sub = None;
                }
            }
        });
        wrote && fits
    }

    /// Counts a frame of node slot `slot` that Render copied with no value (the source
    /// instance had none for the tapped port). Real-time safe: one atomic add.
    pub fn note_empty(&self, slot: u16) {
        if let Some(c) = self.taps.node_empty.get(usize::from(slot)) {
            c.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The track bound to track slot `slot` ([`PreviewTaps::track`]). Real-time safe.
    #[must_use]
    pub fn track_binding(&self, slot: u16) -> Option<TrackBinding> {
        self.taps.track(slot)
    }

    /// Fill and publish the frame of `tap` if it has subscribers. Real-time safe: no
    /// allocation, no lock; `fill` must keep `len ≤ rgba.len()` (the capacity is fixed per
    /// bus). Returns `false` when skipped.
    pub fn write(&mut self, tap: PreviewTap, fill: impl FnOnce(&mut PreviewFrame)) -> bool {
        if !self.taps.wants(tap) {
            return false;
        }
        let Some((_, input)) = self.slots.iter_mut().find(|(t, _)| *t == tap) else {
            return false;
        };
        let f = input.input_buffer_mut();
        // A frame written through `fill` holds `rgba` unless `fill` packs it.
        f.packed_sub = None;
        fill(f);
        f.tap = tap;
        f.len = f.len.min(u32::try_from(f.rgba.len()).unwrap_or(u32::MAX));
        input.publish();
        true
    }
}

/// The Preview thread's end of the bus.
pub struct PreviewOutputs {
    slots: Vec<(PreviewTap, triple_buffer::Output<PreviewFrame>)>,
}

impl std::fmt::Debug for PreviewOutputs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewOutputs").finish_non_exhaustive()
    }
}

impl PreviewOutputs {
    /// Latest frame of `tap` (`None` before the first publish).
    fn latest(&mut self, tap: PreviewTap) -> Option<&PreviewFrame> {
        let (_, out) = self.slots.iter_mut().find(|(t, _)| *t == tap)?;
        out.update();
        let f = out.output_buffer();
        (f.frame != FrameIndex::default() || f.len > 0).then_some(f)
    }
}

/// Create the bus for frames of up to `capacity` pixels.
#[must_use]
pub fn preview_bus(capacity: usize) -> (PreviewInput, PreviewOutputs, Arc<PreviewTaps>) {
    let taps = Arc::new(PreviewTaps::default());
    let (input, outputs) = preview_bus_with_taps(capacity, &taps);
    (input, outputs, taps)
}

/// A replacement bus of `capacity` pixels sharing an existing subscriber mask (the show grew
/// beyond the current capacity, or Render was replaced after a hang). Control allocates it;
/// the input travels to Render inside the `ShowSwap` and the outputs to the Preview thread
/// through [`PreviewCmd::ReplaceOutputs`].
#[must_use]
pub fn preview_bus_with_taps(
    capacity: usize,
    taps: &Arc<PreviewTaps>,
) -> (PreviewInput, PreviewOutputs) {
    let mut inputs = Vec::new();
    let mut outputs = Vec::new();
    for tap in PreviewTap::all() {
        let (i, o) = triple_buffer::triple_buffer(&PreviewFrame::with_capacity(tap, capacity));
        inputs.push((tap, i));
        outputs.push((tap, o));
    }
    (
        PreviewInput {
            slots: inputs,
            taps: Arc::clone(taps),
            capacity,
        },
        PreviewOutputs { slots: outputs },
    )
}

/// Requests to the Preview thread (from Control).
#[derive(Debug)]
#[non_exhaustive]
pub enum PreviewCmd {
    /// Open a `pixels` stream.
    Open {
        /// Connection.
        client: ClientId,
        /// Stream id (per connection).
        stream_id: u16,
        /// Params.
        params: PixelsStreamParams,
        /// Rate.
        rate_hz: f32,
        /// Sink.
        sink: StreamSink,
    },
    /// Open a `node_tap` stream reading preview slot `slot` (01-10).
    OpenNodeTap {
        /// Connection.
        client: ClientId,
        /// Stream id (per connection).
        stream_id: u16,
        /// Preview slot (`PreviewTap::Node(slot)`).
        slot: u16,
        /// Generation of the slot binding; frames of other generations are dropped.
        generation: u32,
        /// Thumbnail or scalar.
        view: NodeTapView,
        /// Rate.
        rate_hz: f32,
        /// Sink.
        sink: StreamSink,
    },
    /// A `node_tap` stream got a new target or view (`stream.update {params}`): read
    /// `slot` with `generation` from now on.
    RetargetNodeTap {
        /// Connection.
        client: ClientId,
        /// Stream.
        stream_id: u16,
        /// Preview slot.
        slot: u16,
        /// Generation of the new binding.
        generation: u32,
        /// Thumbnail or scalar.
        view: NodeTapView,
    },
    /// Bind track slot `slot` (`PreviewTap::Track(slot)`) to a track before a stream opens on
    /// it or is retargeted to it (Control's track tap registry, E7).
    BindTrack {
        /// Track slot.
        slot: u16,
        /// Track and generation.
        binding: TrackBinding,
    },
    /// Front-view pixel positions of a new stage (from the epoch they name on); the thread
    /// keeps the newest few, so frames of the previous epoch still find theirs.
    Geometry(Arc<ThumbGeometry>),
    /// `stream.update`.
    Update {
        /// Connection.
        client: ClientId,
        /// Stream.
        stream_id: u16,
        /// Force a keyframe.
        force_keyframe: bool,
        /// New rate.
        rate_hz: Option<f32>,
        /// New params.
        params: Option<PixelsStreamParams>,
    },
    /// `stream.close`.
    Close {
        /// Connection.
        client: ClientId,
        /// Stream.
        stream_id: u16,
    },
    /// Connection gone: close its streams.
    CloseClient {
        /// Connection.
        client: ClientId,
    },
    /// Read from a new bus from now on (Control created a larger one, or a fresh one for a
    /// replacement Render thread). Every stream restarts with a keyframe.
    ReplaceOutputs(PreviewOutputs),
    /// Stop the thread.
    Shutdown,
}

struct Stream {
    client: ClientId,
    id: u16,
    params: PixelsStreamParams,
    tap: PreviewTap,
    period: Duration,
    due: Instant,
    encoder: PixelEncoder,
    sink: StreamSink,
    last: Option<(Epoch, FrameIndex)>,
    /// Track taps: generation of the slot binding the stream reads (0 for other taps).
    generation: u32,
}

fn period(rate_hz: f32) -> Duration {
    Duration::from_secs_f64(1.0 / f64::from(rate_hz.clamp(0.1, 240.0)))
}

impl Stream {
    fn new(
        client: ClientId,
        id: u16,
        params: PixelsStreamParams,
        rate_hz: f32,
        sink: StreamSink,
        taps: &PreviewTaps,
    ) -> Self {
        let tap = PreviewTap::of(&params);
        Self {
            client,
            id,
            generation: track_generation(taps, tap),
            tap,
            encoder: PixelEncoder::new(PixelEncoderConfig::new(id, params.encoding)),
            params,
            period: period(rate_hz),
            due: Instant::now(),
            sink,
            last: None,
        }
    }
}

/// The binding generation a stream on `tap` reads (track taps; 0 otherwise).
fn track_generation(taps: &PreviewTaps, tap: PreviewTap) -> u32 {
    match tap {
        PreviewTap::Track(slot) => taps.track(slot).map_or(0, |b| b.generation),
        _ => 0,
    }
}

/// A `node_tap` stream (kind 3).
struct NodeStream {
    client: ClientId,
    id: u16,
    slot: u16,
    generation: u32,
    view: NodeTapView,
    period: Duration,
    due: Instant,
    sink: StreamSink,
    seq: u32,
    last: Option<(Epoch, FrameIndex)>,
    thumbs: Thumbnailer,
    /// Frames sent / dropped, the last send (or the open) and the stall being reported.
    sent: u64,
    drops: NodeTapDrops,
    last_sent: Instant,
    last_drop: Option<NodeTapStallCause>,
    stall: Option<NodeTapStall>,
}

impl NodeStream {
    const fn tap(&self) -> PreviewTap {
        PreviewTap::Node(self.slot)
    }

    /// A frame was not sent for `cause`.
    fn dropped(&mut self, cause: NodeTapStallCause) {
        self.drops.add(cause);
        self.last_drop = Some(cause);
    }

    /// A frame was sent: any stall is over.
    fn served(&mut self, now: Instant) {
        self.sent += 1;
        self.last_sent = now;
        self.last_drop = None;
        if self.stall.take().is_some() {
            tracing::info!(
                stream = self.id,
                client = self.client.0,
                "node_tap stream resumed"
            );
        }
    }

    /// Reports the stream as stalled once it has sent nothing for [`NODE_STALL`]: the cause of
    /// its last dropped frame, else `Stale` (Render published nothing new for its slot).
    fn check_stall(&mut self, now: Instant) {
        if self.stall.is_some() || now.saturating_duration_since(self.last_sent) < NODE_STALL {
            return;
        }
        let cause = self.last_drop.unwrap_or(NodeTapStallCause::Stale);
        let since = std::time::SystemTime::now()
            .checked_sub(now.saturating_duration_since(self.last_sent))
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        tracing::warn!(
            stream = self.id,
            client = self.client.0,
            slot = self.slot,
            ?cause,
            "node_tap stream has sent nothing for {} ms",
            now.saturating_duration_since(self.last_sent).as_millis()
        );
        self.stall = Some(NodeTapStall {
            client: self.client.0,
            stream_id: self.id,
            cause,
            since_ms: since,
        });
    }

    fn health(&self) -> NodeStreamHealth {
        NodeStreamHealth {
            client: self.client,
            stream_id: self.id,
            slot: self.slot,
            sent: self.sent,
            drops: self.drops,
            stall: self.stall.clone(),
        }
    }
}

/// Stage geometries kept for thumbnails (the current and the previous stage, so frames
/// rendered before a swap still rasterize).
const GEOMETRIES: usize = 2;

/// Reused conversion state.
#[derive(Default)]
struct Scratch {
    pixels: Vec<u8>,
    msgs: Vec<Arc<[u8]>>,
}

/// Everything the Preview thread serves.
#[derive(Default)]
struct Streams {
    pixels: Vec<Stream>,
    nodes: Vec<NodeStream>,
    geometries: Vec<Arc<ThumbGeometry>>,
    /// The node stream set changed (opened, retargeted, closed): republish its health.
    node_health_stale: bool,
}

impl Streams {
    fn mask(&self) -> u64 {
        let px = self.pixels.iter().fold(0, |m, s| m | s.tap.bit());
        self.nodes.iter().fold(px, |m, s| m | s.tap().bit())
    }

    fn is_empty(&self) -> bool {
        self.pixels.is_empty() && self.nodes.is_empty()
    }

    /// Fastest `Master` stream rate, Hz (0: none).
    fn master_hz(&self) -> f32 {
        self.pixels
            .iter()
            .filter(|s| s.tap == PreviewTap::Master)
            .map(|s| s.period.as_secs_f32())
            .filter(|p| *p > 0.0)
            .map(|p| 1.0 / p)
            .fold(0.0, f32::max)
    }

    /// The layout every `Master` stream wants, if they agree and the GPU packs its format.
    fn pack_request(&self) -> Option<PackRequest> {
        let mut req = None;
        for s in self.pixels.iter().filter(|s| s.tap == PreviewTap::Master) {
            let p = &s.params;
            if !matches!(p.format, PixelFormat::Rgb8 | PixelFormat::Rgb565) {
                return None;
            }
            let r = PackRequest {
                format: p.format,
                range: p.range.unwrap_or([0, u32::MAX]),
                decimate: p.decimate.max(1),
            };
            match req {
                None => req = Some(r),
                Some(q) if q == r => {}
                Some(_) => return None,
            }
        }
        req
    }

    /// Publishes the subscriber mask, the master rate and the pack request to Render.
    fn publish(&self, taps: &PreviewTaps) {
        // Rate and layout first: a new master subscriber is never paced by a stale (slower)
        // rate, nor served a stale layout (the Preview thread converts `rgba` meanwhile).
        taps.store_master_rate(self.master_hz());
        taps.store_pack(self.pack_request());
        taps.store(self.mask());
    }

    fn next_due(&self) -> Option<Instant> {
        let px = self.pixels.iter().map(|s| s.due);
        px.chain(self.nodes.iter().map(|s| s.due)).min()
    }
}

/// What became of one node tap frame.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum NodeServed {
    /// Handed to the connection (a full connection drops it there, like any stream frame).
    Sent,
    /// Not sent, for this cause.
    Dropped(NodeTapStallCause),
    /// The connection is gone.
    Gone,
}

/// Encode the latest frame of a node tap and push it.
fn serve_node(
    stream: &mut NodeStream,
    frame: &PreviewFrame,
    geometries: &[Arc<ThumbGeometry>],
    scratch: &mut Scratch,
) -> NodeServed {
    if frame.pixels().is_empty() {
        // Render had no value to copy (counted there too, `PreviewInput::note_empty`).
        return NodeServed::Dropped(NodeTapStallCause::Empty);
    }
    let geom = geometry_for(geometries, frame.epoch, frame.pixels().len());
    if !encode_node_payload(
        stream.view,
        frame,
        geom,
        &mut stream.thumbs,
        &mut scratch.pixels,
    ) {
        let thumb_of_frame = matches!(stream.view, NodeTapView::Thumb { .. }) && !frame.node_scalar;
        return NodeServed::Dropped(if thumb_of_frame && geom.is_none() {
            NodeTapStallCause::NoGeometry
        } else {
            NodeTapStallCause::Encode
        });
    }
    scratch.msgs.clear();
    if let Err(e) = encode_node_frame(
        stream.id,
        stream.seq,
        frame,
        &scratch.pixels,
        &mut scratch.msgs,
    ) {
        tracing::warn!(stream = stream.id, error = %e, "node_tap frame not encoded");
        return NodeServed::Dropped(NodeTapStallCause::Encode);
    }
    stream.seq = stream.seq.wrapping_add(1);
    for m in scratch.msgs.drain(..) {
        match stream.sink.try_send(StreamFrame {
            stream_id: stream.id,
            bytes: m,
        }) {
            Ok(()) => {}
            // Slow connection: drop the rest of this frame (every node frame is a keyframe).
            Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => return NodeServed::Sent,
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => return NodeServed::Gone,
        }
    }
    NodeServed::Sent
}

/// Encode the latest frame for one stream and push it (counting `Master` frames by path in
/// `taps`). Returns `false` if the sink is gone.
fn serve(
    stream: &mut Stream,
    frame: &PreviewFrame,
    scratch: &mut Scratch,
    taps: &PreviewTaps,
) -> bool {
    let px = frame.pixels();
    let tap = stream.tap.wire_tap();
    let (sub, data): (PixelsSubHeader, &[u8]) = if let Some(packed) = frame.packed_sub {
        // Packed on the GPU: forwarded as is when it is exactly what `convert` would have
        // produced for this stream; otherwise this frame has nothing for it (the request
        // follows the streams, so only a stream that just opened or changed sees this).
        let n = frame.packed_of;
        let [first, end] = window(n, stream.params.range);
        let want = convert_layout(
            n,
            first,
            end,
            stream.params.decimate,
            stream.params.format,
            tap,
        );
        if want != packed {
            return true;
        }
        (packed, frame.packed_bytes())
    } else {
        let n = u32::try_from(px.len()).unwrap_or(u32::MAX);
        let [first, end] = window(n, stream.params.range);
        let sub = convert(
            px,
            first,
            end,
            stream.params.decimate,
            stream.params.format,
            tap,
            &mut scratch.pixels,
        );
        (sub, &scratch.pixels[..])
    };
    scratch.msgs.clear();
    if let Err(e) = stream.encoder.encode(
        &sub,
        data,
        frame.epoch.0,
        frame.frame_time.0,
        frame.frozen,
        &mut scratch.msgs,
    ) {
        tracing::warn!(stream = stream.id, error = %e, "preview frame not encoded");
        return true;
    }
    if stream.tap == PreviewTap::Master {
        let by = if frame.packed_sub.is_some() {
            &taps.master_packed
        } else {
            &taps.master_converted
        };
        by.fetch_add(1, Ordering::Relaxed);
    }
    for m in scratch.msgs.drain(..) {
        match stream.sink.try_send(StreamFrame {
            stream_id: stream.id,
            bytes: m,
        }) {
            Ok(()) => {}
            Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                // Slow connection: drop the rest of this frame; the next one is a keyframe
                // so the client's delta base stays valid.
                stream.encoder.force_keyframe();
                return true;
            }
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => return false,
        }
    }
    true
}

/// Handle to the Preview thread.
#[derive(Debug)]
pub struct PreviewThread {
    thread: Option<std::thread::JoinHandle<()>>,
    cmds: crossbeam_channel::Sender<PreviewCmd>,
}

impl PreviewThread {
    /// Spawn the Preview thread (`lux-preview`). Stream open/update/close requests arrive from
    /// Control through `cmds` (see [`PreviewThread::sender`]).
    ///
    /// # Errors
    /// Thread spawn failure.
    pub fn spawn(outputs: PreviewOutputs, taps: Arc<PreviewTaps>) -> std::io::Result<Self> {
        let (tx, rx) = crossbeam_channel::bounded(256);
        let thread = std::thread::Builder::new()
            .name("lux-preview".to_owned())
            .spawn(move || run(outputs, &taps, &rx))?;
        Ok(Self {
            thread: Some(thread),
            cmds: tx,
        })
    }

    /// Command sender (give it to Control).
    #[must_use]
    pub fn sender(&self) -> crossbeam_channel::Sender<PreviewCmd> {
        self.cmds.clone()
    }

    /// Stop and join.
    pub fn shutdown(mut self) {
        let _ = self.cmds.send(PreviewCmd::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(mut outputs: PreviewOutputs, taps: &PreviewTaps, rx: &Receiver<PreviewCmd>) {
    let mut streams = Streams::default();
    let mut scratch = Scratch::default();
    loop {
        let now = Instant::now();
        let wait = streams.next_due().map_or(Duration::from_millis(250), |d| {
            d.saturating_duration_since(now)
        });
        match rx.recv_timeout(wait) {
            Ok(cmd) => {
                if !apply(cmd, &mut streams, &mut outputs, taps) {
                    break;
                }
                while let Ok(cmd) = rx.try_recv() {
                    if !apply(cmd, &mut streams, &mut outputs, taps) {
                        taps.store(0);
                        return;
                    }
                }
                streams.publish(taps);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        let now = Instant::now();
        let mut gone = Vec::new();
        for (i, s) in streams.pixels.iter_mut().enumerate() {
            if s.due > now {
                continue;
            }
            s.due = (s.due + s.period).max(now);
            let Some(frame) = outputs.latest(s.tap) else {
                continue;
            };
            // A rebound track slot: frames of the previous track until Render catches up.
            if frame.node_generation != s.generation {
                continue;
            }
            let key = (frame.epoch, frame.frame);
            if s.last == Some(key) {
                // No newer frame yet (Render publishes the master only as often as the
                // fastest stream sends, `PreviewTaps::master_due`, so a send can fall just
                // before a publish): retry shortly rather than wait a whole period, which also
                // settles the stream's phase just after Render's publishes.
                s.due = now + s.period / 8;
                continue;
            }
            s.last = Some(key);
            if !serve(s, frame, &mut scratch, taps) {
                gone.push(i);
            }
        }
        for i in gone.drain(..).rev() {
            streams.pixels.swap_remove(i);
        }
        let Streams {
            nodes, geometries, ..
        } = &mut streams;
        let mut health_changed = false;
        for (i, s) in nodes.iter_mut().enumerate() {
            if s.due > now {
                continue;
            }
            s.due = (s.due + s.period).max(now);
            let before = (s.sent, s.drops, s.stall.is_some());
            match outputs.latest(s.tap()) {
                None => {}
                // A reused slot: frames of the previous binding until the recompile lands.
                Some(frame) if frame.node_generation != s.generation => {
                    let key = (frame.epoch, frame.frame);
                    if s.last != Some(key) {
                        s.last = Some(key);
                        s.dropped(NodeTapStallCause::Generation);
                    }
                }
                Some(frame) => {
                    let key = (frame.epoch, frame.frame);
                    if s.last != Some(key) {
                        s.last = Some(key);
                        match serve_node(s, frame, geometries, &mut scratch) {
                            NodeServed::Sent => s.served(now),
                            NodeServed::Dropped(cause) => s.dropped(cause),
                            NodeServed::Gone => gone.push(i),
                        }
                    }
                }
            }
            s.check_stall(now);
            health_changed |= before != (s.sent, s.drops, s.stall.is_some());
        }
        let closed = !gone.is_empty();
        for i in gone.into_iter().rev() {
            streams.nodes.swap_remove(i);
        }
        if health_changed || closed || streams.node_health_stale {
            streams.node_health_stale = false;
            taps.set_node_health(streams.nodes.iter().map(NodeStream::health).collect());
        }
        streams.publish(taps);
        if streams.is_empty() {
            taps.store(0);
        }
    }
    taps.store(0);
}

/// Apply a command; `false` to stop.
fn apply(
    cmd: PreviewCmd,
    streams: &mut Streams,
    outputs: &mut PreviewOutputs,
    taps: &PreviewTaps,
) -> bool {
    match cmd {
        PreviewCmd::Open {
            client,
            stream_id,
            params,
            rate_hz,
            sink,
        } => {
            close_stream(streams, client, stream_id);
            streams
                .pixels
                .push(Stream::new(client, stream_id, params, rate_hz, sink, taps));
        }
        PreviewCmd::BindTrack { slot, binding } => taps.bind_track(slot, binding),
        PreviewCmd::OpenNodeTap {
            client,
            stream_id,
            slot,
            generation,
            view,
            rate_hz,
            sink,
        } => {
            close_stream(streams, client, stream_id);
            streams.nodes.push(NodeStream {
                client,
                id: stream_id,
                slot,
                generation,
                view,
                period: period(rate_hz),
                due: Instant::now(),
                sink,
                seq: 0,
                last: None,
                thumbs: Thumbnailer::default(),
                sent: 0,
                drops: NodeTapDrops::default(),
                last_sent: Instant::now(),
                last_drop: None,
                stall: None,
            });
            streams.node_health_stale = true;
        }
        PreviewCmd::RetargetNodeTap {
            client,
            stream_id,
            slot,
            generation,
            view,
        } => {
            if let Some(s) = streams
                .nodes
                .iter_mut()
                .find(|s| s.client == client && s.id == stream_id)
            {
                s.slot = slot;
                s.generation = generation;
                s.view = view;
                s.last = None;
                // The new target gets its own second before it counts as stalled.
                s.last_sent = Instant::now();
                s.last_drop = None;
                s.stall = None;
            }
            streams.node_health_stale = true;
        }
        PreviewCmd::Geometry(g) => {
            streams.geometries.push(g);
            streams.geometries.sort_by_key(|g| g.epoch);
            let excess = streams.geometries.len().saturating_sub(GEOMETRIES);
            streams.geometries.drain(..excess);
        }
        PreviewCmd::Update {
            client,
            stream_id,
            force_keyframe,
            rate_hz,
            params,
        } => {
            if let Some(s) = streams
                .pixels
                .iter_mut()
                .find(|s| s.client == client && s.id == stream_id)
            {
                if let Some(r) = rate_hz {
                    s.period = period(r);
                }
                if let Some(p) = params {
                    s.tap = PreviewTap::of(&p);
                    s.generation = track_generation(taps, s.tap);
                    s.encoder.set_encoding(p.encoding);
                    s.params = p;
                }
                if force_keyframe {
                    s.encoder.force_keyframe();
                    s.last = None;
                }
            } else if let Some(s) = streams
                .nodes
                .iter_mut()
                .find(|s| s.client == client && s.id == stream_id)
            {
                if let Some(r) = rate_hz {
                    s.period = period(r);
                }
                if force_keyframe {
                    s.last = None;
                }
            }
        }
        PreviewCmd::Close { client, stream_id } => {
            close_stream(streams, client, stream_id);
            streams.node_health_stale = true;
        }
        PreviewCmd::CloseClient { client } => {
            streams.pixels.retain(|s| s.client != client);
            streams.nodes.retain(|s| s.client != client);
            streams.node_health_stale = true;
        }
        PreviewCmd::ReplaceOutputs(new) => {
            // The old outputs are dropped here, on the Preview thread (non-RT).
            *outputs = new;
            for s in &mut streams.pixels {
                s.encoder.force_keyframe();
                s.last = None;
            }
            for s in &mut streams.nodes {
                s.last = None;
            }
        }
        PreviewCmd::Shutdown => return false,
    }
    true
}

fn close_stream(streams: &mut Streams, client: ClientId, stream_id: u16) {
    streams
        .pixels
        .retain(|s| !(s.client == client && s.id == stream_id));
    streams
        .nodes
        .retain(|s| !(s.client == client && s.id == stream_id));
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use lux_api::stream::frame::Reassembler;
    use lux_api::stream::pixels::PixelDecoder;

    use super::*;

    #[test]
    fn master_preview_is_paced_to_the_fastest_master_stream() {
        let taps = PreviewTaps::default();
        // No rate known: every tick.
        assert_eq!(taps.master_every(60.0), 1);
        taps.store_master_rate(30.0);
        assert_eq!(taps.master_every(60.0), 2);
        assert_eq!(taps.master_every(59.94), 2);
        assert_eq!(taps.master_every(120.0), 4);
        // Never fewer masters than the stream sends.
        assert_eq!(taps.master_every(50.0), 1);
        assert_eq!(taps.master_every(30.0), 1);
        taps.store_master_rate(15.0);
        assert_eq!(taps.master_every(60.0), 4);
        taps.store_master_rate(60.0);
        assert_eq!(taps.master_every(60.0), 1);
        taps.store_master_rate(0.0);
        assert_eq!(taps.master_every(60.0), 1);
        // Due only with subscribers, on every `master_every`-th frame.
        taps.store_master_rate(30.0);
        assert!(!taps.master_due(FrameIndex(4), 60.0));
        taps.store(PreviewTap::Master.bit());
        assert!(taps.master_due(FrameIndex(4), 60.0));
        assert!(!taps.master_due(FrameIndex(5), 60.0));
    }

    #[test]
    fn gpu_packed_master_frames_are_forwarded_as_the_cpu_encoder_would_send_them() {
        let (mut input, outputs, taps) = preview_bus(64);
        let preview = PreviewThread::spawn(outputs, taps.clone()).unwrap();
        let (sink, mut rx) = tokio::sync::mpsc::channel(64);
        let params = PixelsStreamParams {
            format: PixelFormat::Rgb565,
            range: Some([3, 50]),
            decimate: 4,
            encoding: lux_api::stream::pixels::PixelEncoding::Raw,
            ..PixelsStreamParams::default()
        };
        preview
            .sender()
            .send(PreviewCmd::Open {
                client: ClientId(5),
                stream_id: 9,
                params,
                rate_hz: 30.0,
                sink,
            })
            .unwrap();
        let t0 = Instant::now();
        while !taps.wants(PreviewTap::Master) {
            assert!(t0.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        // The request follows the stream, and Render paces the master to its rate.
        let req = input.pack_request().unwrap();
        assert_eq!(
            req,
            PackRequest {
                format: PixelFormat::Rgb565,
                range: [3, 50],
                decimate: 4
            }
        );
        assert_eq!(taps.master_every(60.0), 2);
        // A 40-pixel master: [3, 40) every 4th pixel = 10 pixels, 20 bytes.
        let sub = req.layout(40);
        assert_eq!((sub.first_pixel, sub.count, sub.decimate), (3, 10, 4));
        let bytes: Vec<u8> = (0..20u8).map(|b| b.wrapping_mul(37)).collect();
        assert!(input.write_packed((Epoch(1), FrameIndex(2), MonoNs(5)), 40, sub, &bytes));
        let mut re = Reassembler::new();
        let mut dec = PixelDecoder::new();
        let msg = rx.blocking_recv().unwrap();
        let a = re.push(&msg.bytes).unwrap().unwrap();
        let h = a.header;
        let payload = a.payload.to_vec();
        let got = dec.decode(&h, &payload).unwrap();
        assert_eq!(got.data, &bytes[..]);
        // A layout the stream did not ask for is not sent to it.
        let other = PackRequest { decimate: 2, ..req }.layout(40);
        assert!(input.write_packed((Epoch(1), FrameIndex(4), MonoNs(9)), 40, other, &[0; 64]));
        std::thread::sleep(Duration::from_millis(120));
        assert!(rx.try_recv().is_err());
        preview.shutdown();
    }

    /// 01-10: a `node_tap` stream never freezes silently. Every frame it cannot send is
    /// counted by cause (Render's empty copies on its side too), and a stream that sends
    /// nothing for `NODE_STALL` is reported with the cause until a frame goes out again.
    #[test]
    fn node_tap_frames_that_cannot_be_sent_are_counted_and_a_stall_is_reported() {
        const SLOT: u16 = 2;
        const GEN: u32 = 7;
        let (mut input, outputs, taps) = preview_bus(16);
        let preview = PreviewThread::spawn(outputs, taps.clone()).unwrap();
        let (sink, mut rx) = tokio::sync::mpsc::channel(64);
        let tx = preview.sender();
        tx.send(PreviewCmd::OpenNodeTap {
            client: ClientId(4),
            stream_id: 9,
            slot: SLOT,
            generation: GEN,
            view: NodeTapView::Thumb { w: 4, h: 2 },
            rate_hz: 200.0,
            sink,
        })
        .unwrap();
        let wait = |what: &str, ok: &dyn Fn(&PreviewHealth) -> bool| {
            let t0 = Instant::now();
            loop {
                let h = taps.health();
                if ok(&h) {
                    return h;
                }
                assert!(t0.elapsed() < Duration::from_secs(10), "{what}: {h:?}");
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        wait("subscribed", &|_| taps.wants(PreviewTap::Node(SLOT)));
        let mut frame_no = 0u64;
        let mut write = |input: &mut PreviewInput, generation: u32, len: u32| {
            frame_no += 1;
            assert!(input.write(PreviewTap::Node(SLOT), |f| {
                f.epoch = Epoch(3);
                f.frame = FrameIndex(frame_no);
                f.node_generation = generation;
                f.node_scalar = false;
                f.len = len;
                for p in f.rgba.iter_mut().take(len as usize) {
                    *p = [0.5, 0.25, 0.0, 0.0];
                }
            }));
            if len == 0 {
                input.note_empty(SLOT);
            }
        };
        let drops = |h: &PreviewHealth| h.streams.first().map(|s| s.drops).unwrap_or_default();
        // Render copied nothing.
        write(&mut input, GEN, 0);
        let h = wait("empty", &|h| drops(h).empty == 1);
        assert_eq!(h.empty_writes[usize::from(SLOT)], 1);
        // A frame of 4 pixels, but no stage geometry of 4 pixels yet.
        write(&mut input, GEN, 4);
        wait("no geometry", &|h| drops(h).no_geometry == 1);
        // A frame of another binding (a slot reused before the recompile landed).
        write(&mut input, GEN + 1, 4);
        wait("generation", &|h| drops(h).generation == 1);
        // Nothing has gone out for a second: stalled, with the last cause.
        let h = wait("stall", &|h| h.stalls().count() == 1);
        let stall = h.stalls().next().unwrap();
        assert_eq!((stall.client, stall.stream_id), (4, 9));
        assert_eq!(stall.cause, NodeTapStallCause::Generation);
        assert!(rx.try_recv().is_err(), "nothing was sent");
        // The geometry arrives and a good frame goes out: the stall is over.
        tx.send(PreviewCmd::Geometry(Arc::new(ThumbGeometry {
            epoch: Epoch(3),
            xy: vec![[0.0, 0.0], [1.0, 0.0], [2.0, 1.0], [3.0, 1.0]].into(),
            min: [0.0, 0.0],
            max: [3.0, 1.0],
        })))
        .unwrap();
        std::thread::sleep(Duration::from_millis(20));
        write(&mut input, GEN, 4);
        let h = wait("resumed", &|h| {
            h.streams.first().is_some_and(|s| s.sent == 1)
        });
        assert_eq!(h.stalls().count(), 0);
        assert_eq!(h.faults(), 4, "3 drops + 1 empty copy: {h:?}");
        assert_eq!(rx.blocking_recv().unwrap().stream_id, 9);
        preview.shutdown();
    }

    #[test]
    fn render_publishes_only_wanted_taps_and_preview_streams_them() {
        let (mut input, outputs, taps) = preview_bus(64);
        assert!(!input.write(PreviewTap::Master, |_| {}));
        let preview = PreviewThread::spawn(outputs, taps.clone()).unwrap();
        let (sink, mut rx) = tokio::sync::mpsc::channel(64);
        preview
            .sender()
            .send(PreviewCmd::Open {
                client: ClientId(5),
                stream_id: 3,
                params: PixelsStreamParams::default(),
                rate_hz: 200.0,
                sink,
            })
            .unwrap();
        let t0 = Instant::now();
        while !taps.wants(PreviewTap::Master) {
            assert!(t0.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        let mut decoded = Vec::new();
        let mut re = Reassembler::new();
        let mut dec = PixelDecoder::new();
        for f in 1..=3u64 {
            assert!(input.write(PreviewTap::Master, |fr| {
                fr.epoch = Epoch(1);
                fr.frame = FrameIndex(f);
                fr.frame_time = MonoNs(f * 10_000_000);
                fr.len = 4;
                for p in fr.rgba.iter_mut().take(4) {
                    #[allow(clippy::cast_precision_loss)]
                    let v = f as f32 / 4.0;
                    *p = [v, 0.0, 0.0, 0.0];
                }
            }));
            let msg = rx.blocking_recv().unwrap();
            assert_eq!(msg.stream_id, 3);
            let a = re.push(&msg.bytes).unwrap().unwrap();
            let h = a.header;
            let payload = a.payload.to_vec();
            decoded.push(dec.decode(&h, &payload).unwrap().data.to_vec());
        }
        assert_eq!(decoded.len(), 3);
        assert_eq!(decoded[0].len(), 12);
        assert_ne!(decoded[0], decoded[2]);
        preview
            .sender()
            .send(PreviewCmd::CloseClient {
                client: ClientId(5),
            })
            .unwrap();
        let t0 = Instant::now();
        while taps.load() != 0 {
            assert!(t0.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        preview.shutdown();
    }
}
