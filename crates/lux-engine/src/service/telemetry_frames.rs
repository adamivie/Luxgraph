//! `telemetry_frames` streams on Control (01 §17.1, 07 §8.8 R9; M1c-C1 X5).
//!
//! While at least one stream is open, the host keeps Render's frame stats (per-node CPU
//! timings, GPU kernel timings where the device has timestamp queries). Every service
//! iteration [`TelemetryStreams::pump`] moves the new stats into each stream's bounded backlog
//! and, at the stream's rate (at most [`MAX_RATE_HZ`]), sends one LXB1 kind-7 message with
//! every frame since its previous message ([`lux_api::stream::telemetry`]). A sink that is
//! full keeps the backlog for the next send; frames beyond [`MAX_RECORDS`] are dropped and
//! counted in the next header.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lux_api::LuxError;
use lux_api::control::{StreamFrame, StreamSink};
use lux_api::proto::TelemetryFramesParams;
use lux_api::stream::frame::{FrameMeta, split};
use lux_api::stream::telemetry::{GpuTiming, MAX_RECORDS, NodeFilter, TelemetryHeader, encode};
use lux_api::stream::{FrameFlags, MAX_CHUNK, StreamKind};
use lux_commands::ClientId;
use lux_core::rt::FrameStats;

/// Highest send rate of a `telemetry_frames` stream (requests above are clamped).
pub const MAX_RATE_HZ: f32 = 30.0;
/// Frames between a record and the frame its GPU values belong to (timestamp readbacks
/// complete about two ticks later).
pub const GPU_LAG: u8 = 2;

/// One open stream.
#[derive(Debug)]
struct Sub {
    sink: StreamSink,
    params: TelemetryFramesParams,
    interval: Duration,
    next_send: Instant,
    backlog: VecDeque<FrameStats>,
    dropped: u32,
    seq: u32,
}

/// Every open `telemetry_frames` stream of the engine.
#[derive(Debug, Default)]
pub struct TelemetryStreams {
    subs: HashMap<(ClientId, u16), Sub>,
    scratch: Vec<FrameStats>,
    payload: Vec<u8>,
}

/// Parses and checks the params of a `telemetry_frames` stream.
///
/// # Errors
/// `invalid_params` for malformed params or `max_nodes` outside `1..=64`.
pub fn parse_params(v: &serde_json::Value) -> Result<TelemetryFramesParams, LuxError> {
    let p: TelemetryFramesParams = if v.is_null() {
        TelemetryFramesParams::default()
    } else {
        serde_json::from_value(v.clone()).map_err(LuxError::invalid_params)?
    };
    if !(1..=64).contains(&p.max_nodes) {
        return Err(LuxError::invalid_params(
            "max_nodes must be within 1..=64 (the engine keeps the 64 most expensive nodes)",
        ));
    }
    Ok(p)
}

fn interval_of(rate_hz: f32) -> Duration {
    let hz = if rate_hz.is_finite() && rate_hz > 0.0 {
        rate_hz.min(MAX_RATE_HZ)
    } else {
        MAX_RATE_HZ
    };
    Duration::from_secs_f32(1.0 / hz)
}

impl TelemetryStreams {
    /// Whether any stream is open (the host keeps frame stats only then).
    #[must_use]
    pub fn active(&self) -> bool {
        !self.subs.is_empty()
    }

    /// Number of open streams.
    #[must_use]
    pub fn len(&self) -> usize {
        self.subs.len()
    }

    /// Whether no stream is open.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.subs.is_empty()
    }

    /// Whether `(client, stream_id)` is a telemetry stream.
    #[must_use]
    pub fn contains(&self, client: ClientId, stream_id: u16) -> bool {
        self.subs.contains_key(&(client, stream_id))
    }

    /// Opens (or reopens) a stream.
    pub fn open(
        &mut self,
        client: ClientId,
        stream_id: u16,
        params: TelemetryFramesParams,
        rate_hz: f32,
        sink: StreamSink,
        now: Instant,
    ) {
        self.subs.insert(
            (client, stream_id),
            Sub {
                sink,
                params,
                interval: interval_of(rate_hz),
                next_send: now,
                backlog: VecDeque::with_capacity(MAX_RECORDS),
                dropped: 0,
                seq: 0,
            },
        );
    }

    /// `stream.update`: a new rate and / or params. `false` if the stream is not open.
    pub fn update(
        &mut self,
        client: ClientId,
        stream_id: u16,
        rate_hz: Option<f32>,
        params: Option<TelemetryFramesParams>,
    ) -> bool {
        let Some(s) = self.subs.get_mut(&(client, stream_id)) else {
            return false;
        };
        if let Some(r) = rate_hz {
            s.interval = interval_of(r);
        }
        if let Some(p) = params {
            s.params = p;
        }
        true
    }

    /// Closes a stream; `true` if it was open.
    pub fn close(&mut self, client: ClientId, stream_id: u16) -> bool {
        self.subs.remove(&(client, stream_id)).is_some()
    }

    /// Closes every stream of `client`.
    pub fn close_client(&mut self, client: ClientId) {
        self.subs.retain(|(c, _), _| *c != client);
    }

    /// Distributes the frame stats `drain` yields and sends what is due. `header` gives the
    /// GPU timing mode and the frame budget (ns).
    pub fn pump(
        &mut self,
        now: Instant,
        drain: impl FnOnce(&mut Vec<FrameStats>),
        header: (GpuTiming, u32),
    ) {
        if self.subs.is_empty() {
            return;
        }
        self.scratch.clear();
        drain(&mut self.scratch);
        let Self {
            subs,
            scratch,
            payload,
        } = self;
        let (gpu_timing, frame_budget_ns) = header;
        subs.retain(|&(_, stream_id), s| {
            for f in scratch.iter() {
                if s.backlog.len() >= MAX_RECORDS {
                    s.backlog.pop_front();
                    s.dropped = s.dropped.saturating_add(1);
                }
                s.backlog.push_back(*f);
            }
            if now < s.next_send || s.backlog.is_empty() {
                return true;
            }
            s.next_send = now + s.interval;
            let frames = s.backlog.make_contiguous();
            let filter = NodeFilter {
                nodes: s.params.nodes,
                instances: s.params.instances.as_deref(),
                max_nodes: s.params.max_nodes,
            };
            let measured = gpu_timing == GpuTiming::Measured;
            encode(
                &TelemetryHeader {
                    gpu_timing,
                    gpu_lag: if measured { GPU_LAG } else { 0 },
                    dropped: u16::try_from(s.dropped).unwrap_or(u16::MAX),
                    frame_budget_ns,
                },
                frames,
                &filter,
                payload,
            );
            let Some(last) = frames.last() else {
                return true;
            };
            #[allow(clippy::cast_possible_truncation)] // the header carries the low 32 bits
            let epoch_lo = last.epoch.0 as u32;
            let meta = FrameMeta {
                kind: StreamKind::Telemetry,
                flags: FrameFlags(FrameFlags::KEYFRAME),
                stream_id,
                seq: s.seq,
                epoch_lo,
                // Records carry their frame indices; a batch has no single frame time.
                frame_time_ns: 0,
            };
            let mut msgs: Vec<Arc<[u8]>> = Vec::new();
            if split(&meta, payload, MAX_CHUNK, &mut msgs).is_err() {
                // Cannot happen with at most MAX_RECORDS records; drop the batch, keep going.
                s.dropped = s
                    .dropped
                    .saturating_add(u32::try_from(frames.len()).unwrap_or(0));
                s.backlog.clear();
                return true;
            }
            let mut sent_all = true;
            for bytes in msgs {
                match s.sink.try_send(StreamFrame { stream_id, bytes }) {
                    Ok(()) => {}
                    Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                        sent_all = false;
                        break;
                    }
                    // The connection is gone: forget the stream.
                    Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => return false,
                }
            }
            if sent_all {
                s.seq = s.seq.wrapping_add(1);
                s.backlog.clear();
                s.dropped = 0;
            }
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lux_api::stream::Lxb1Header;
    use lux_api::stream::telemetry::decode;
    use lux_core::rt::{GPU_NONE, NodeTiming};
    use lux_core::time::{Epoch, FrameIndex};

    fn stats(frame: u64) -> FrameStats {
        let mut s = FrameStats::new(FrameIndex(frame), Epoch(5));
        s.record_node(NodeTiming {
            instance: 1,
            node: 2,
            cpu_ns: 1000,
            gpu_ns: GPU_NONE,
        });
        s
    }

    fn header(bytes: &[u8]) -> Lxb1Header {
        Lxb1Header::decode(bytes).unwrap_or_else(|e| panic!("bad LXB1 header: {e:?}"))
    }

    #[test]
    fn sends_every_frame_since_the_last_message_at_the_rate() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let mut t = TelemetryStreams::default();
        let t0 = Instant::now();
        t.open(
            ClientId(1),
            9,
            TelemetryFramesParams::default(),
            10.0,
            tx,
            t0,
        );
        assert!(t.active());
        t.pump(
            t0,
            |o| o.extend([stats(1), stats(2)]),
            (GpuTiming::CpuBackend, 16_666_666),
        );
        let m = rx
            .try_recv()
            .unwrap_or_else(|e| panic!("first message: {e}"));
        assert_eq!(m.stream_id, 9);
        let h = header(&m.bytes);
        assert_eq!(h.kind, StreamKind::Telemetry);
        let (th, recs) = decode(&m.bytes[lux_api::stream::HEADER_LEN..])
            .unwrap_or_else(|e| panic!("decode: {e}"));
        assert_eq!(th.gpu_timing, GpuTiming::CpuBackend);
        assert_eq!(th.frame_budget_ns, 16_666_666);
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[1].frame, 2);
        assert_eq!(recs[0].nodes.len(), 1);
        // Not due yet: frames wait in the backlog.
        t.pump(
            t0 + Duration::from_millis(20),
            |o| o.push(stats(3)),
            (GpuTiming::CpuBackend, 1),
        );
        assert!(rx.try_recv().is_err());
        t.pump(
            t0 + Duration::from_millis(120),
            |o| o.push(stats(4)),
            (GpuTiming::CpuBackend, 1),
        );
        let m = rx
            .try_recv()
            .unwrap_or_else(|e| panic!("second message: {e}"));
        let (_, recs) = decode(&m.bytes[lux_api::stream::HEADER_LEN..])
            .unwrap_or_else(|e| panic!("decode: {e}"));
        assert_eq!(recs.iter().map(|r| r.frame).collect::<Vec<_>>(), [3, 4]);
        assert_eq!(header(&m.bytes).seq, 1);
    }

    #[test]
    fn overflow_is_counted_and_closed_sinks_are_forgotten() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let mut t = TelemetryStreams::default();
        let t0 = Instant::now();
        let p = TelemetryFramesParams {
            nodes: false,
            ..TelemetryFramesParams::default()
        };
        t.open(ClientId(1), 1, p, 1.0, tx, t0 + Duration::from_secs(10));
        let n = MAX_RECORDS as u64 + 10;
        t.pump(
            t0,
            |o| o.extend((0..n).map(stats)),
            (GpuTiming::Unsupported, 1),
        );
        t.pump(
            t0 + Duration::from_secs(10),
            |_| {},
            (GpuTiming::Unsupported, 1),
        );
        let m = rx.try_recv().unwrap_or_else(|e| panic!("message: {e}"));
        let (th, recs) = decode(&m.bytes[lux_api::stream::HEADER_LEN..])
            .unwrap_or_else(|e| panic!("decode: {e}"));
        assert_eq!(th.dropped, 10);
        assert_eq!(th.gpu_lag, 0);
        assert_eq!(recs.len(), MAX_RECORDS);
        assert!(recs.iter().all(|r| r.nodes.is_empty()));
        drop(rx);
        t.pump(
            t0 + Duration::from_secs(20),
            |o| o.push(stats(1)),
            (GpuTiming::Unsupported, 1),
        );
        assert!(!t.active());
    }

    #[test]
    fn params_are_checked() {
        assert!(parse_params(&serde_json::Value::Null).is_ok());
        assert!(parse_params(&serde_json::json!({"max_nodes": 0})).is_err());
        assert!(parse_params(&serde_json::json!({"max_nodes": 65})).is_err());
        let p = parse_params(&serde_json::json!({"instances": [3], "max_nodes": 8}))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(p.instances, Some(vec![3]));
    }
}
