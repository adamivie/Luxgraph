//! Readback snapshot (01 §5.6, channel C8), M1a owner key **compiler** (buffers are sized by
//! the Compiler per epoch and handed over with the swap; Render writes them in place every
//! `readback_every` ticks into a triple buffer; Control reads the latest and republishes an
//! immutable [`lux_api::ReadbackSnapshot`] for the API at ≤ 30 Hz).
#![allow(clippy::unimplemented)] // M1a skeleton: owner bodies are `unimplemented!("owner: …")`.

use lux_core::{Epoch, FrameIndex, MonoNs};
use lux_show::transport::TransportSnapshot;

/// One readback, preallocated (Render never allocates to fill it).
#[derive(Clone, Debug)]
pub struct Readback {
    /// Epoch.
    pub epoch: Epoch,
    /// Frame.
    pub frame: FrameIndex,
    /// Frame time.
    pub frame_time: MonoNs,
    /// Resolved value per slot (len = slots in epoch; capacity = max slots).
    pub resolved: Box<[[f32; 4]]>,
    /// `live_active` bitset per slot.
    pub live_mask: Box<[u64]>,
    /// `arr_overridden` bitset per slot (06 SC-06-2).
    pub arr_mask: Box<[u64]>,
    /// Back-to-arrangement lit.
    pub bta_needed: bool,
    /// Transport.
    pub transport: Option<TransportSnapshot>,
}

impl Readback {
    /// Preallocate for `slots` slots.
    #[must_use]
    pub fn with_capacity(slots: usize) -> Self {
        let words = slots.div_ceil(64);
        Self {
            epoch: Epoch::default(),
            frame: FrameIndex::default(),
            frame_time: MonoNs::default(),
            resolved: vec![[0.0; 4]; slots].into_boxed_slice(),
            live_mask: vec![0; words].into_boxed_slice(),
            arr_mask: vec![0; words].into_boxed_slice(),
            bta_needed: false,
            transport: None,
        }
    }

    /// Immutable API view (allocates; Control thread only).
    #[must_use]
    pub fn to_snapshot(&self) -> lux_api::ReadbackSnapshot {
        unimplemented!("owner: compiler agent")
    }
}
