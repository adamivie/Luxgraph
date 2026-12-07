//! Per-frame statistics (01 §17.1, channel C10). Fixed-size and `Copy`.

use super::overrides::FrameFlags;
use crate::time::{Epoch, FrameIndex};

/// Number of per-node timings carried per frame.
pub const MAX_NODE_TIMINGS: usize = 64;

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

/// Timing of one node instance.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct NodeTiming {
    /// Graph instance index in the show.
    pub instance: u32,
    /// Node index in the program.
    pub node: u32,
    /// CPU time.
    pub cpu_ns: u32,
    /// GPU time (0 on CPU backend).
    pub gpu_ns: u32,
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
        let (min_i, min_ns) = self
            .nodes
            .iter()
            .enumerate()
            .map(|(i, x)| (i, x.cpu_ns))
            .min_by_key(|&(_, ns)| ns)
            .unwrap_or((0, 0));
        if t.cpu_ns > min_ns {
            self.other_nodes_ns = self.other_nodes_ns.saturating_add(min_ns);
            self.nodes[min_i] = t;
        } else {
            self.other_nodes_ns = self.other_nodes_ns.saturating_add(t.cpu_ns);
        }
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
}
