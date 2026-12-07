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

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError};
use lux_api::StreamFrame;
use lux_api::control::StreamSink;
use lux_api::proto::PixelsStreamParams;
use lux_api::stream::pixels::{
    PixelEncoder, PixelEncoderConfig, PixelTap, PixelsSubHeader, convert,
};
use lux_commands::ClientId;
use lux_core::{Epoch, FrameIndex, MonoNs};

/// Track taps with their own buffer (`Track(i)` for `i < TRACK_SLOTS`).
pub const TRACK_SLOTS: u16 = 8;
/// `node_tap` preview slots (`Node(i)` for `i < NODE_SLOTS`, 01-10). A slot is bound to one
/// `(graph, node, port)` by Control; the compile materializes that output
/// (`ShowCompiler::set_taps`) and Render copies it with [`fill_node_tap`].
pub const NODE_SLOTS: u16 = 8;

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
    /// Bit in [`PreviewTaps`] (tracks share bits modulo 61 above the fixed taps).
    #[must_use]
    pub const fn bit(self) -> u64 {
        match self {
            Self::Master => 1,
            Self::Wire => 1 << 1,
            Self::OutputLight => 1 << 2,
            Self::Track(i) => 1 << (3 + (i as u64 % 53)),
            Self::Node(i) => 1 << (56 + (i as u64 % 8)),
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

/// Copies a node tap of a graph runtime into preview slot `slot` when it has subscribers
/// (Render side, RT-safe: the frame buffers are preallocated). Returns whether a frame was
/// published.
pub fn fill_node_tap(
    input: &mut PreviewInput,
    slot: u16,
    runtime: &lux_render::GraphRuntime,
    node: lux_core::id::NodeId,
    port: &str,
) -> bool {
    let tap = PreviewTap::Node(slot);
    if !input.wants(tap) {
        return false;
    }
    let Some(src) = runtime.tap_frame(node, port) else {
        return false;
    };
    input.write(tap, |f| {
        let n = src.r.len().min(f.rgba.len());
        let at = |plane: &[f32], i: usize| plane.get(i).copied().unwrap_or(0.0);
        for (i, px) in f.rgba.iter_mut().enumerate().take(n) {
            *px = [at(src.r, i), at(src.g, i), at(src.b, i), at(src.w, i)];
        }
        f.len = u32::try_from(n).unwrap_or(u32::MAX);
    })
}

/// Subscriber bitmask written by the Preview thread, read by Render each tick (Relaxed).
#[derive(Debug, Default)]
pub struct PreviewTaps(AtomicU64);

impl PreviewTaps {
    /// Current mask.
    #[must_use]
    pub fn load(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }

    /// Replace the mask.
    pub fn store(&self, mask: u64) {
        self.0.store(mask, Ordering::Relaxed);
    }

    /// `true` if `tap` has subscribers.
    #[must_use]
    pub fn wants(&self, tap: PreviewTap) -> bool {
        self.load() & tap.bit() != 0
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
    /// Linear RGBW per pixel (PixelTable order).
    pub rgba: Box<[[f32; 4]]>,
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
            rgba: vec![[0.0; 4]; capacity].into_boxed_slice(),
        }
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
    ) -> Self {
        Self {
            client,
            id,
            tap: PreviewTap::of(&params),
            encoder: PixelEncoder::new(PixelEncoderConfig::new(id, params.encoding)),
            params,
            period: period(rate_hz),
            due: Instant::now(),
            sink,
            last: None,
        }
    }
}

/// Reused conversion state.
#[derive(Default)]
struct Scratch {
    pixels: Vec<u8>,
    msgs: Vec<Arc<[u8]>>,
}

/// Encode the latest frame for one stream and push it. Returns `false` if the sink is gone.
fn serve(stream: &mut Stream, frame: &PreviewFrame, scratch: &mut Scratch) -> bool {
    let px = frame.pixels();
    let n = u32::try_from(px.len()).unwrap_or(u32::MAX);
    let (first, end) = stream
        .params
        .range
        .map_or((0, n), |[a, b]| (a.min(n), b.min(n).max(a.min(n))));
    let sub: PixelsSubHeader = convert(
        px,
        first,
        end,
        stream.params.decimate,
        stream.params.format,
        stream.tap.wire_tap(),
        &mut scratch.pixels,
    );
    scratch.msgs.clear();
    if let Err(e) = stream.encoder.encode(
        &sub,
        &scratch.pixels,
        frame.epoch.0,
        frame.frame_time.0,
        frame.frozen,
        &mut scratch.msgs,
    ) {
        tracing::warn!(stream = stream.id, error = %e, "preview frame not encoded");
        return true;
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
    let mut streams: Vec<Stream> = Vec::new();
    let mut scratch = Scratch::default();
    loop {
        let now = Instant::now();
        let wait = streams
            .iter()
            .map(|s| s.due.saturating_duration_since(now))
            .min()
            .unwrap_or(Duration::from_millis(250));
        match rx.recv_timeout(wait) {
            Ok(cmd) => {
                if !apply(cmd, &mut streams, &mut outputs) {
                    break;
                }
                while let Ok(cmd) = rx.try_recv() {
                    if !apply(cmd, &mut streams, &mut outputs) {
                        taps.store(0);
                        return;
                    }
                }
                taps.store(streams.iter().fold(0, |m, s| m | s.tap.bit()));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        let now = Instant::now();
        let mut gone = Vec::new();
        for (i, s) in streams.iter_mut().enumerate() {
            if s.due > now {
                continue;
            }
            s.due = (s.due + s.period).max(now);
            let Some(frame) = outputs.latest(s.tap) else {
                continue;
            };
            let key = (frame.epoch, frame.frame);
            if s.last == Some(key) {
                continue;
            }
            s.last = Some(key);
            if !serve(s, frame, &mut scratch) {
                gone.push(i);
            }
        }
        for i in gone.into_iter().rev() {
            streams.swap_remove(i);
        }
        if streams.is_empty() {
            taps.store(0);
        }
    }
    taps.store(0);
}

/// Apply a command; `false` to stop.
fn apply(cmd: PreviewCmd, streams: &mut Vec<Stream>, outputs: &mut PreviewOutputs) -> bool {
    match cmd {
        PreviewCmd::Open {
            client,
            stream_id,
            params,
            rate_hz,
            sink,
        } => {
            streams.retain(|s| !(s.client == client && s.id == stream_id));
            streams.push(Stream::new(client, stream_id, params, rate_hz, sink));
        }
        PreviewCmd::Update {
            client,
            stream_id,
            force_keyframe,
            rate_hz,
            params,
        } => {
            if let Some(s) = streams
                .iter_mut()
                .find(|s| s.client == client && s.id == stream_id)
            {
                if let Some(r) = rate_hz {
                    s.period = period(r);
                }
                if let Some(p) = params {
                    s.tap = PreviewTap::of(&p);
                    s.encoder.set_encoding(p.encoding);
                    s.params = p;
                }
                if force_keyframe {
                    s.encoder.force_keyframe();
                    s.last = None;
                }
            }
        }
        PreviewCmd::Close { client, stream_id } => {
            streams.retain(|s| !(s.client == client && s.id == stream_id));
        }
        PreviewCmd::CloseClient { client } => streams.retain(|s| s.client != client),
        PreviewCmd::ReplaceOutputs(new) => {
            // The old outputs are dropped here, on the Preview thread (non-RT).
            *outputs = new;
            for s in streams.iter_mut() {
                s.encoder.force_keyframe();
                s.last = None;
            }
        }
        PreviewCmd::Shutdown => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use lux_api::stream::frame::Reassembler;
    use lux_api::stream::pixels::PixelDecoder;

    use super::*;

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
