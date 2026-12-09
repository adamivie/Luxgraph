//! Per-frame statistics (01 §17.1, channel C10). Fixed-size and `Copy`.

use super::overrides::FrameFlags;
use crate::time::{Epoch, FrameIndex};

/// Number of per-node timings carried per frame.
pub const MAX_NODE_TIMINGS: usize = 64;

/// Sections of [`FrameStats::gpu_section_ns`].
pub const GPU_SECTIONS: usize = 9;

/// Indices into [`FrameStats::phase_ns`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Phase {
    /// Swap (step 0).
    Swap = 0,
    /// Event drain (1a + 2).
    Drain = 1,
    /// Modulation (3).
    Modulation = 2,
    /// Graph evaluation.
    Graphs = 3,
    /// Mixer composite.
    Mixer = 4,
    /// Colour pipeline.
    Color = 5,
    /// Publish to the frame bus.
    Publish = 6,
    /// Everything else.
    Other = 7,
}

/// `gpu_ns` / `gpu_frame_ns` value meaning "not measured" (a measured 0 and "unknown" differ;
/// the `telemetry_frames` payload's `GPU_NONE`).
pub const GPU_NONE: u32 = u32::MAX;

/// Timing of one node instance.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct NodeTiming {
    /// Graph instance index in the show.
    pub instance: u32,
    /// Node index in the program.
    pub node: u32,
    /// CPU time.
    pub cpu_ns: u32,
    /// GPU time ([`GPU_NONE`] when not measured; 0 on the CPU backend in older producers).
    pub gpu_ns: u32,
}

impl NodeTiming {
    /// CPU plus measured GPU time: the rank of the entry among a frame's node timings.
    #[must_use]
    pub const fn cost(&self) -> u64 {
        let gpu = if self.gpu_ns == GPU_NONE {
            0
        } else {
            self.gpu_ns as u64
        };
        self.cpu_ns as u64 + gpu
    }
}

/// Statistics of one rendered frame.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct FrameStats {
    /// Frame index.
    pub frame: FrameIndex,
    /// Epoch that rendered it.
    pub epoch: Epoch,
    /// Wake lateness vs. the grid deadline (negative = early).
    pub wake_lateness_ns: i32,
    /// Per-phase times, see [`Phase`].
    pub phase_ns: [u32; 8],
    /// Transport advance + arrangement (steps 1b–1c).
    pub arr_ns: u32,
    /// Total CPU render time.
    pub cpu_render_ns: u32,
    /// GPU frame time (0 if unsupported / CPU backend).
    pub gpu_frame_ns: u32,
    /// Control events drained.
    pub events_drained: u16,
    /// Control events dropped (stale epoch etc.).
    pub events_dropped: u16,
    /// Number of valid entries in `nodes`.
    pub node_count: u16,
    /// Top node timings.
    pub nodes: [NodeTiming; MAX_NODE_TIMINGS],
    /// Sum of node times not in `nodes`.
    pub other_nodes_ns: u32,
    /// Flags.
    pub flags: FrameFlags,
    /// GPU backend: host wall time of the GPU tick's sections (controls, poll, encoder,
    /// record, submit, consume, then consume's copy, unmap and unpack; diagnostics, not on the
    /// telemetry wire). Zero on the CPU backend.
    pub gpu_section_ns: [u32; GPU_SECTIONS],
    /// GPU backend: compute dispatches recorded this tick (0 on the CPU backend).
    pub gpu_dispatches: u32,
    /// GPU backend: frames of readback latency the presented master had (1 or 2 live; 0 on
    /// the CPU backend or when synchronous).
    pub gpu_latency_frames: u8,
    /// GPU backend: compute passes recorded this tick (untimed dispatches share passes).
    pub gpu_passes: u32,
    /// GPU backend, pipelined: master downloads first seen complete this tick, by ticks since
    /// their submit (`[1, 2, 3, ≥4]`).
    pub gpu_done_age: [u8; 4],
}

impl FrameStats {
    /// Zeroed stats for `frame` / `epoch`.
    #[must_use]
    pub const fn new(frame: FrameIndex, epoch: Epoch) -> Self {
        Self {
            frame,
            epoch,
            wake_lateness_ns: 0,
            phase_ns: [0; 8],
            arr_ns: 0,
            cpu_render_ns: 0,
            gpu_frame_ns: 0,
            events_drained: 0,
            events_dropped: 0,
            node_count: 0,
            nodes: [NodeTiming {
                instance: 0,
                node: 0,
                cpu_ns: 0,
                gpu_ns: 0,
            }; MAX_NODE_TIMINGS],
            other_nodes_ns: 0,
            flags: FrameFlags::empty(),
            gpu_section_ns: [0; GPU_SECTIONS],
            gpu_dispatches: 0,
            gpu_latency_frames: 0,
            gpu_passes: 0,
            gpu_done_age: [0; 4],
        }
    }

    /// Adds `ns` to a phase (saturating).
    #[inline]
    pub fn add_phase(&mut self, phase: Phase, ns: u32) {
        let p = &mut self.phase_ns[phase as usize];
        *p = p.saturating_add(ns);
    }

    /// Records a node timing, keeping the `MAX_NODE_TIMINGS` most expensive and summing the
    /// rest into `other_nodes_ns`. O(64) worst case, no allocation.
    pub fn record_node(&mut self, t: NodeTiming) {
        let n = usize::from(self.node_count);
        if n < MAX_NODE_TIMINGS {
            self.nodes[n] = t;
            self.node_count += 1;
            return;
        }
        let (min_i, min_cost) = self
            .nodes
            .iter()
            .enumerate()
            .map(|(i, x)| (i, x.cost()))
            .min_by_key(|&(_, c)| c)
            .unwrap_or((0, 0));
        if t.cost() > min_cost {
            let evicted = self.nodes[min_i].cpu_ns;
            self.other_nodes_ns = self.other_nodes_ns.saturating_add(evicted);
            self.nodes[min_i] = t;
        } else {
            self.other_nodes_ns = self.other_nodes_ns.saturating_add(t.cpu_ns);
        }
    }

    /// Adds a CPU time to the entry of `(instance, node)`, or records a new entry (GPU time
    /// not measured) when the frame has none. O(64), no allocation.
    pub fn add_cpu(&mut self, instance: u32, node: u32, cpu_ns: u32) {
        let n = usize::from(self.node_count);
        if let Some(e) = self.nodes[..n]
            .iter_mut()
            .find(|e| e.instance == instance && e.node == node)
        {
            e.cpu_ns = e.cpu_ns.saturating_add(cpu_ns);
            return;
        }
        self.record_node(NodeTiming {
            instance,
            node,
            cpu_ns,
            gpu_ns: GPU_NONE,
        });
    }

    /// Adds a measured GPU time to the entry of `(instance, node)`, or records a GPU-only
    /// entry (CPU time 0) when the frame has none. O(64), no allocation.
    pub fn add_gpu(&mut self, instance: u32, node: u32, gpu_ns: u32) {
        let n = usize::from(self.node_count);
        if let Some(e) = self.nodes[..n]
            .iter_mut()
            .find(|e| e.instance == instance && e.node == node)
        {
            e.gpu_ns = if e.gpu_ns == GPU_NONE {
                gpu_ns
            } else {
                e.gpu_ns.saturating_add(gpu_ns).min(GPU_NONE - 1)
            };
            return;
        }
        self.record_node(NodeTiming {
            instance,
            node,
            cpu_ns: 0,
            gpu_ns,
        });
    }

    /// Valid node timings.
    #[must_use]
    pub fn nodes(&self) -> &[NodeTiming] {
        &self.nodes[..usize::from(self.node_count)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_top_nodes() {
        let mut s = FrameStats::new(FrameIndex(1), Epoch(1));
        for i in 0..100u32 {
            s.record_node(NodeTiming {
                instance: 0,
                node: i,
                cpu_ns: i,
                gpu_ns: 0,
            });
        }
        assert_eq!(s.nodes().len(), 64);
        let min = s.nodes().iter().map(|n| n.cpu_ns).min().unwrap();
        assert_eq!(min, 36);
        assert_eq!(s.other_nodes_ns, (0..36).sum::<u32>());
        s.add_phase(Phase::Mixer, 5);
        assert_eq!(s.phase_ns[4], 5);
    }

    #[test]
    fn gpu_times_merge_into_their_entry_and_rank() {
        let mut s = FrameStats::new(FrameIndex(1), Epoch(1));
        s.record_node(NodeTiming {
            instance: 2,
            node: 7,
            cpu_ns: 10,
            gpu_ns: GPU_NONE,
        });
        s.add_gpu(2, 7, 500);
        s.add_gpu(2, 7, 100);
        s.add_gpu(3, 1, 40);
        s.add_cpu(3, 1, 5);
        assert_eq!(s.nodes().len(), 2);
        assert_eq!(s.nodes()[0].gpu_ns, 600);
        assert_eq!(
            s.nodes()[1],
            NodeTiming {
                instance: 3,
                node: 1,
                cpu_ns: 5,
                gpu_ns: 40
            }
        );
        // A full frame keeps the GPU-heavy entry over cheap CPU-only ones.
        for i in 0..70u32 {
            s.record_node(NodeTiming {
                instance: 0,
                node: i,
                cpu_ns: 20,
                gpu_ns: GPU_NONE,
            });
        }
        assert!(s.nodes().iter().any(|n| n.instance == 2 && n.gpu_ns == 600));
    }
}
