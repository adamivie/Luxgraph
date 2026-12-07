//! `FrameOut` and the frame bus (01 §8.2, 04 §7; channel C7).
//!
//! Render writes the back buffer and publishes; Output reads the latest. Neither blocks.
//! `FrameOut.epoch` and `.plan` identify the epoch that produced `encoded` (01 S2, errata E7).
//! (01 carries `Arc<CompiledShow>`; `lux-output` sits below `lux-engine`, so the frame carries
//! that show's `Arc<OutputPlan>` instead, which is all Output looks up. Same S2/S3 semantics.)

use std::sync::Arc;

use lux_core::mem::AlignedBuf;
use lux_core::rt::FrameFlags;
use lux_core::time::{Epoch, FrameIndex, MonoNs};

use crate::plan::OutputPlan;

/// Encoded wire bytes of one frame (04 §7.1).
#[derive(Clone, Debug)]
pub struct EncodedBuffers {
    /// Payload arena (`plan.arena_bytes` used, 64-byte aligned device regions).
    pub arena: AlignedBuf<u8>,
    /// Epoch whose plan layout produced these bytes (= `FrameOut.epoch`).
    pub plan_epoch: Epoch,
    /// Per device: written this frame.
    pub written: Box<[bool]>,
}

impl EncodedBuffers {
    /// Zeroed buffers with room for `arena_bytes` and `devices` devices.
    #[must_use]
    pub fn new(arena_bytes: usize, devices: usize) -> Self {
        Self {
            arena: AlignedBuf::filled(arena_bytes, 0),
            plan_epoch: Epoch::BOOT,
            written: vec![false; devices].into_boxed_slice(),
        }
    }

    /// Arena capacity in bytes.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.arena.len()
    }
}

/// One rendered, colour-encoded frame on its way to Output.
#[derive(Clone, Debug)]
pub struct FrameOut {
    /// Frame index.
    pub frame: FrameIndex,
    /// Presentation time.
    pub frame_time: MonoNs,
    /// Epoch that produced `encoded`.
    pub epoch: Epoch,
    /// That epoch's output plan (refcount bump only on the RT thread).
    pub plan: Option<Arc<OutputPlan>>,
    /// Wire bytes.
    pub encoded: EncodedBuffers,
    /// Flags.
    pub flags: FrameFlags,
}

impl FrameOut {
    /// Empty black frame with the given buffer capacity.
    #[must_use]
    pub fn empty(arena_bytes: usize, devices: usize) -> Self {
        Self {
            frame: FrameIndex(0),
            frame_time: MonoNs::ZERO,
            epoch: Epoch::BOOT,
            plan: None,
            encoded: EncodedBuffers::new(arena_bytes, devices),
            flags: FrameFlags::BLACK,
        }
    }
}

/// Render side of the frame bus.
pub struct FrameBusWriter {
    input: triple_buffer::Input<FrameOut>,
}

/// Output side of the frame bus.
pub struct FrameBusReader {
    output: triple_buffer::Output<FrameOut>,
}

impl std::fmt::Debug for FrameBusWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FrameBusWriter")
    }
}

impl std::fmt::Debug for FrameBusReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FrameBusReader")
    }
}

/// Creates the bus with three copies of `initial` (allocates; non-RT).
#[must_use]
pub fn frame_bus(initial: &FrameOut) -> (FrameBusWriter, FrameBusReader) {
    let (input, output) = triple_buffer::triple_buffer(initial);
    (FrameBusWriter { input }, FrameBusReader { output })
}

impl FrameBusWriter {
    /// The back buffer to fill (RT-safe).
    pub fn back(&mut self) -> &mut FrameOut {
        self.input.input_buffer_mut()
    }

    /// Publishes the back buffer (RT-safe). Returns true if the previous frame was never read.
    pub fn publish(&mut self) -> bool {
        self.input.publish()
    }
}

impl FrameBusReader {
    /// Latest published frame (RT-safe; returns the previous one if nothing new).
    pub fn latest(&mut self) -> &FrameOut {
        self.output.read()
    }

    /// True if a newer frame is waiting.
    #[must_use]
    pub fn has_new(&self) -> bool {
        self.output.updated()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bus_hands_over_latest() {
        let (mut w, mut r) = frame_bus(&FrameOut::empty(64, 1));
        assert!(!r.has_new());
        w.back().frame = FrameIndex(1);
        w.back().encoded.arena[0] = 7;
        w.publish();
        w.back().frame = FrameIndex(2);
        w.publish();
        assert!(r.has_new());
        let f = r.latest();
        assert_eq!(f.frame, FrameIndex(2));
        assert_eq!(r.latest().frame, FrameIndex(2));
    }
}
