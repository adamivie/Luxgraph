//! The `telemetry_frames` payload (LXB1 kind 7; 01 §10.8, §17.1; 07 §8.8; M1c-C1 X5).
//!
//! One message carries every rendered frame since the previous message of the stream (at most
//! [`MAX_RECORDS`]; older ones are dropped and counted in `dropped`). Little-endian:
//!
//! ```text
//! header (16 bytes)
//!   u8  version            = 1
//!   u8  gpu_timing         GpuTiming (0 cpu backend, 1 measured, 2 unsupported, 3 disabled)
//!   u8  gpu_lag            GPU values of a record belong to frame `frame - gpu_lag`
//!   u8  reserved           = 0
//!   u16 record_count
//!   u16 dropped            records dropped since the previous message (saturating)
//!   u32 frame_budget_ns    1e9 / render_hz (the overlay's "% of frame budget")
//!   u32 reserved           = 0
//! record_count × record (72 bytes + 16 × node_count)
//!   u64 frame
//!   u32 epoch              low 32 bits (matches `telemetry.layout.epoch`)
//!   i32 wake_lateness_ns
//!   u32 phase_ns[8]        swap, drain, modulation, graphs, mixer, color, publish, other
//!   u32 arr_ns
//!   u32 cpu_render_ns
//!   u32 gpu_frame_ns       GPU_NONE when not measured
//!   u16 events_drained
//!   u16 events_dropped
//!   u16 flags              FrameFlags bits (late, degraded, black, frozen)
//!   u16 node_count
//!   u32 other_nodes_ns     CPU time of the nodes not listed
//!   node_count × node (16 bytes)
//!     u32 instance         `telemetry.layout` instance idx
//!     u32 node             node index; with KERNEL_BIT set, a fused GPU kernel id
//!     u32 cpu_ns
//!     u32 gpu_ns           GPU_NONE when not measured (CPU node, CPU backend, unsupported)
//! ```
//!
//! "Unavailable" is never encoded as 0: a measured 0 ns and "not measured" differ, so the
//! Studio can show "GPU timing unavailable" honestly.

use lux_core::rt::{FrameFlags, FrameStats, NodeTiming};
use lux_core::time::{Epoch, FrameIndex};

/// Payload format version.
pub const VERSION: u8 = 1;
/// Header bytes.
pub const HEADER_LEN: usize = 16;
/// Fixed bytes of one record (before its node entries).
pub const RECORD_LEN: usize = 72;
/// Bytes of one node entry.
pub const NODE_LEN: usize = 16;
/// Most records per message.
pub const MAX_RECORDS: usize = 256;
/// `gpu_ns` / `gpu_frame_ns` value meaning "not measured".
pub const GPU_NONE: u32 = u32::MAX;
/// Bit of [`NodeEntry::node`] marking a fused GPU kernel (the low bits are the kernel id of
/// `telemetry.layout` `kernels[].id`; its nodes share the time, shown as "≈" by the Studio).
pub const KERNEL_BIT: u32 = 0x8000_0000;

/// Whether GPU times are measured (header byte 1).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum GpuTiming {
    /// CPU backend: there is no GPU work to time.
    #[default]
    CpuBackend = 0,
    /// Timestamp queries are in use; GPU values are valid unless [`GPU_NONE`].
    Measured = 1,
    /// The adapter does not support timestamp queries (some GL / WebGPU backends).
    Unsupported = 2,
    /// Supported but switched off (`telemetry.gpu_timestamps = false`).
    Disabled = 3,
}

impl GpuTiming {
    /// Decode the header byte.
    #[must_use]
    pub const fn from_u8(b: u8) -> Option<Self> {
        Some(match b {
            0 => Self::CpuBackend,
            1 => Self::Measured,
            2 => Self::Unsupported,
            3 => Self::Disabled,
            _ => return None,
        })
    }
}

/// Header of one message.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TelemetryHeader {
    /// GPU timing status.
    pub gpu_timing: GpuTiming,
    /// Frames between a record and the frame its GPU values belong to.
    pub gpu_lag: u8,
    /// Records dropped since the previous message.
    pub dropped: u16,
    /// Frame budget (ns).
    pub frame_budget_ns: u32,
}

/// One node entry.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct NodeEntry {
    /// Instance idx.
    pub instance: u32,
    /// Node index, or `KERNEL_BIT | kernel id`.
    pub node: u32,
    /// CPU time (ns).
    pub cpu_ns: u32,
    /// GPU time (ns) or [`GPU_NONE`].
    pub gpu_ns: u32,
}

impl From<NodeTiming> for NodeEntry {
    fn from(t: NodeTiming) -> Self {
        Self {
            instance: t.instance,
            node: t.node,
            cpu_ns: t.cpu_ns,
            gpu_ns: t.gpu_ns,
        }
    }
}

/// One decoded frame record.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TelemetryRecord {
    /// Frame index.
    pub frame: u64,
    /// Epoch (low 32 bits).
    pub epoch: u32,
    /// Wake lateness (ns).
    pub wake_lateness_ns: i32,
    /// Phase times (ns).
    pub phase_ns: [u32; 8],
    /// Arrangement time (ns).
    pub arr_ns: u32,
    /// CPU render time (ns).
    pub cpu_render_ns: u32,
    /// GPU frame time (ns) or [`GPU_NONE`].
    pub gpu_frame_ns: u32,
    /// Events drained.
    pub events_drained: u16,
    /// Events dropped.
    pub events_dropped: u16,
    /// `FrameFlags` bits.
    pub flags: u16,
    /// CPU time of the nodes not listed.
    pub other_nodes_ns: u32,
    /// Node entries.
    pub nodes: Vec<NodeEntry>,
}

/// Which node entries a stream wants (`TelemetryFramesParams`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeFilter<'a> {
    /// Include node entries at all.
    pub nodes: bool,
    /// Only these instances (all if `None`).
    pub instances: Option<&'a [u32]>,
    /// At most this many entries per record (the most expensive first).
    pub max_nodes: u16,
}

impl Default for NodeFilter<'_> {
    fn default() -> Self {
        Self {
            nodes: true,
            instances: None,
            max_nodes: 64,
        }
    }
}

impl NodeFilter<'_> {
    fn keeps(&self, t: &NodeTiming) -> bool {
        self.nodes && self.instances.is_none_or(|i| i.contains(&t.instance))
    }
}

/// Telemetry payload error.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TelemetryError {
    /// Shorter than its declared content.
    #[error("telemetry payload truncated")]
    Truncated,
    /// Unknown version.
    #[error("unsupported telemetry payload version {0}")]
    Version(u8),
    /// Unknown GPU timing byte.
    #[error("unknown gpu timing status {0}")]
    GpuTiming(u8),
    /// Bytes after the last record.
    #[error("{0} trailing bytes after the last telemetry record")]
    Trailing(usize),
}

/// Encode `frames` (oldest first; at most [`MAX_RECORDS`], the newest are kept) into `out`
/// (cleared first). Runs on the API side, never on Render. GPU values the backend did not
/// measure must already be [`GPU_NONE`] in `frames` when `header.gpu_timing` is not
/// [`GpuTiming::Measured`]; this function writes [`GPU_NONE`] for every GPU value in that case.
pub fn encode(
    header: &TelemetryHeader,
    frames: &[FrameStats],
    filter: &NodeFilter<'_>,
    out: &mut Vec<u8>,
) {
    out.clear();
    let skip = frames.len().saturating_sub(MAX_RECORDS);
    let frames = &frames[skip..];
    let dropped = usize::from(header.dropped).saturating_add(skip);
    let measured = header.gpu_timing == GpuTiming::Measured;
    let gpu = |ns: u32| if measured { ns } else { GPU_NONE };
    out.push(VERSION);
    out.push(header.gpu_timing as u8);
    out.push(header.gpu_lag);
    out.push(0);
    put_u16(out, u16::try_from(frames.len()).unwrap_or(u16::MAX));
    put_u16(out, u16::try_from(dropped).unwrap_or(u16::MAX));
    put_u32(out, header.frame_budget_ns);
    put_u32(out, 0);
    let mut picked: Vec<NodeTiming> = Vec::with_capacity(64);
    for f in frames {
        picked.clear();
        let mut other = f.other_nodes_ns;
        for t in f.nodes() {
            if filter.keeps(t) {
                picked.push(*t);
            } else if !filter.nodes {
                other = other.saturating_add(t.cpu_ns);
            }
            // Entries of instances outside `filter.instances` are left out entirely: they are
            // not part of the listed instances' "other" time.
        }
        let cost = |t: &NodeTiming| {
            let g = if measured { t.gpu_ns } else { 0 };
            u64::from(t.cpu_ns) + u64::from(g)
        };
        picked.sort_by_key(|t| std::cmp::Reverse(cost(t)));
        let keep = picked.len().min(usize::from(filter.max_nodes.min(64)));
        for t in &picked[keep..] {
            other = other.saturating_add(t.cpu_ns);
        }
        picked.truncate(keep);
        put_u64(out, f.frame.0);
        #[allow(clippy::cast_possible_truncation)]
        put_u32(out, f.epoch.0 as u32);
        out.extend_from_slice(&f.wake_lateness_ns.to_le_bytes());
        for p in f.phase_ns {
            put_u32(out, p);
        }
        put_u32(out, f.arr_ns);
        put_u32(out, f.cpu_render_ns);
        put_u32(out, gpu(f.gpu_frame_ns));
        put_u16(out, f.events_drained);
        put_u16(out, f.events_dropped);
        put_u16(out, u16::from(f.flags.bits()));
        put_u16(out, u16::try_from(picked.len()).unwrap_or(u16::MAX));
        put_u32(out, other);
        for t in &picked {
            put_u32(out, t.instance);
            put_u32(out, t.node);
            put_u32(out, t.cpu_ns);
            put_u32(out, gpu(t.gpu_ns));
        }
    }
}

/// Decode a payload (tests, tools; the Studio has its own TS decoder of the same layout).
///
/// # Errors
/// [`TelemetryError`].
pub fn decode(b: &[u8]) -> Result<(TelemetryHeader, Vec<TelemetryRecord>), TelemetryError> {
    let mut r = Reader { b, at: 0 };
    let version = r.u8()?;
    if version != VERSION {
        return Err(TelemetryError::Version(version));
    }
    let g = r.u8()?;
    let gpu_timing = GpuTiming::from_u8(g).ok_or(TelemetryError::GpuTiming(g))?;
    let gpu_lag = r.u8()?;
    let _ = r.u8()?;
    let count = r.u16()?;
    let dropped = r.u16()?;
    let frame_budget_ns = r.u32()?;
    let _ = r.u32()?;
    let mut records = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        let mut rec = TelemetryRecord {
            frame: r.u64()?,
            epoch: r.u32()?,
            wake_lateness_ns: r.i32()?,
            ..TelemetryRecord::default()
        };
        for p in &mut rec.phase_ns {
            *p = r.u32()?;
        }
        rec.arr_ns = r.u32()?;
        rec.cpu_render_ns = r.u32()?;
        rec.gpu_frame_ns = r.u32()?;
        rec.events_drained = r.u16()?;
        rec.events_dropped = r.u16()?;
        rec.flags = r.u16()?;
        let n = r.u16()?;
        rec.other_nodes_ns = r.u32()?;
        rec.nodes.reserve(usize::from(n));
        for _ in 0..n {
            rec.nodes.push(NodeEntry {
                instance: r.u32()?,
                node: r.u32()?,
                cpu_ns: r.u32()?,
                gpu_ns: r.u32()?,
            });
        }
        records.push(rec);
    }
    if r.at != b.len() {
        return Err(TelemetryError::Trailing(b.len() - r.at));
    }
    Ok((
        TelemetryHeader {
            gpu_timing,
            gpu_lag,
            dropped,
            frame_budget_ns,
        },
        records,
    ))
}

/// A [`FrameStats`] with the given values (fixtures and tests).
#[must_use]
pub fn sample_stats(frame: u64, epoch: u64, nodes: &[NodeTiming]) -> FrameStats {
    let mut s = FrameStats::new(FrameIndex(frame), Epoch(epoch));
    for t in nodes {
        s.record_node(*t);
    }
    s.flags = FrameFlags::empty();
    s
}

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], TelemetryError> {
        let end = self.at.checked_add(N).ok_or(TelemetryError::Truncated)?;
        let s = self.b.get(self.at..end).ok_or(TelemetryError::Truncated)?;
        self.at = end;
        let mut a = [0u8; N];
        a.copy_from_slice(s);
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8, TelemetryError> {
        Ok(self.take::<1>()?[0])
    }
    fn u16(&mut self) -> Result<u16, TelemetryError> {
        Ok(u16::from_le_bytes(self.take()?))
    }
    fn u32(&mut self) -> Result<u32, TelemetryError> {
        Ok(u32::from_le_bytes(self.take()?))
    }
    fn i32(&mut self) -> Result<i32, TelemetryError> {
        Ok(i32::from_le_bytes(self.take()?))
    }
    fn u64(&mut self) -> Result<u64, TelemetryError> {
        Ok(u64::from_le_bytes(self.take()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(instance: u32, node: u32, cpu_ns: u32, gpu_ns: u32) -> NodeTiming {
        NodeTiming {
            instance,
            node,
            cpu_ns,
            gpu_ns,
        }
    }

    #[test]
    fn round_trip_with_measured_gpu() {
        let mut a = sample_stats(10, 3, &[t(0, 1, 500, 0), t(1, KERNEL_BIT | 2, 0, 900)]);
        a.phase_ns[3] = 1234;
        a.gpu_frame_ns = 4000;
        a.wake_lateness_ns = -20;
        a.flags = FrameFlags::LATE;
        let b = sample_stats(11, 3, &[]);
        let h = TelemetryHeader {
            gpu_timing: GpuTiming::Measured,
            gpu_lag: 2,
            dropped: 1,
            frame_budget_ns: 16_666_667,
        };
        let mut out = Vec::new();
        encode(&h, &[a, b], &NodeFilter::default(), &mut out);
        assert_eq!(out.len(), HEADER_LEN + 2 * RECORD_LEN + 2 * NODE_LEN);
        let (dh, recs) = decode(&out).unwrap();
        assert_eq!(dh, h);
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].frame, 10);
        assert_eq!(recs[0].phase_ns[3], 1234);
        assert_eq!(recs[0].gpu_frame_ns, 4000);
        assert_eq!(recs[0].wake_lateness_ns, -20);
        assert_eq!(recs[0].flags, u16::from(FrameFlags::LATE.bits()));
        // The GPU kernel (900 ns) sorts before the 500 ns CPU node.
        assert_eq!(recs[0].nodes[0].node, KERNEL_BIT | 2);
        assert_eq!(recs[0].nodes[1].gpu_ns, 0);
        assert!(recs[1].nodes.is_empty());
    }

    #[test]
    fn unmeasured_gpu_is_never_zero() {
        let mut a = sample_stats(1, 1, &[t(0, 0, 10, 0)]);
        a.gpu_frame_ns = 0;
        let h = TelemetryHeader {
            gpu_timing: GpuTiming::Unsupported,
            ..TelemetryHeader::default()
        };
        let mut out = Vec::new();
        encode(&h, &[a], &NodeFilter::default(), &mut out);
        let (_, recs) = decode(&out).unwrap();
        assert_eq!(recs[0].gpu_frame_ns, GPU_NONE);
        assert_eq!(recs[0].nodes[0].gpu_ns, GPU_NONE);
    }

    #[test]
    fn filters_cap_nodes_and_keep_the_newest_records() {
        let nodes: Vec<NodeTiming> = (0..10).map(|i| t(i % 2, i, 100 * (i + 1), 0)).collect();
        let a = sample_stats(1, 1, &nodes);
        let only = [1u32];
        let f = NodeFilter {
            nodes: true,
            instances: Some(&only),
            max_nodes: 3,
        };
        let mut out = Vec::new();
        encode(&TelemetryHeader::default(), &[a], &f, &mut out);
        let (_, recs) = decode(&out).unwrap();
        let kept: Vec<u32> = recs[0].nodes.iter().map(|n| n.node).collect();
        assert_eq!(kept, [9, 7, 5]);
        // Instance-1 nodes beyond the cap go to "other": 400 + 200.
        assert_eq!(recs[0].other_nodes_ns, 600);

        let many: Vec<FrameStats> = (0..300).map(|i| sample_stats(i, 1, &[])).collect();
        encode(
            &TelemetryHeader::default(),
            &many,
            &NodeFilter::default(),
            &mut out,
        );
        let (h, recs) = decode(&out).unwrap();
        assert_eq!(recs.len(), MAX_RECORDS);
        assert_eq!(recs[0].frame, 300 - MAX_RECORDS as u64);
        assert_eq!(usize::from(h.dropped), 300 - MAX_RECORDS);
    }

    #[test]
    fn rejects_bad_payloads() {
        let mut out = Vec::new();
        encode(
            &TelemetryHeader::default(),
            &[sample_stats(1, 1, &[])],
            &NodeFilter::default(),
            &mut out,
        );
        assert_eq!(
            decode(&out[..out.len() - 1]),
            Err(TelemetryError::Truncated)
        );
        let mut bad = out.clone();
        bad[0] = 9;
        assert_eq!(decode(&bad), Err(TelemetryError::Version(9)));
        let mut bad = out.clone();
        bad[1] = 7;
        assert_eq!(decode(&bad), Err(TelemetryError::GpuTiming(7)));
        out.push(0);
        assert_eq!(decode(&out), Err(TelemetryError::Trailing(1)));
    }
}
