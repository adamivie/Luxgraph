//! M1 routing tables of the `MixerProgram` (05 §4.3, §6.1–6.3): the parent tree (groups),
//! sends into return buses, insert chains, scope masks and the solo topology masks.
//!
//! **Owner:** mixer agent.

use lux_core::id::InsertId;
use lux_core::rt::{SlotId, SlotState};
use lux_render::BlendMode;

use crate::program::{FrameSlot, ScopeMask, read_slot};
use crate::solo::StripBits;

pub use lux_model::doc::mixer::{BusInputMode as SendAccum, SendTap};

/// One send of a strip (05 §6.3).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct SendRt {
    /// Destination bus strip index.
    pub bus: u16,
    /// The bus input accumulator.
    pub frame: FrameSlot,
    /// Live amount slot `/…/mixer/send/{bus}`.
    pub slot_amount: Option<SlotId>,
    /// Document amount (fallback).
    pub doc_amount: f32,
    /// Tap point.
    pub tap: SendTap,
    /// Accumulation mode of the destination bus.
    pub accum: SendAccum,
}

impl SendRt {
    /// This frame's amount in `[0, 1]` (non-finite → 0).
    #[must_use]
    pub fn amount(&self, slots: &[SlotState]) -> f32 {
        let a = read_slot(slots, self.slot_amount).unwrap_or(self.doc_amount);
        if a.is_finite() {
            a.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// The blend kernel implementing the accumulation (05 §6.3): Add → premultiplied add with
    /// α union; Max → per-channel max (HTP); Over → Normal-over in send order.
    #[must_use]
    pub const fn kernel(&self) -> BlendMode {
        match self.accum {
            SendAccum::Add => BlendMode::Add,
            SendAccum::Max => BlendMode::Htp,
            SendAccum::Over => BlendMode::Normal,
        }
    }
}

/// One insert instance (Frame → Frame `Effect` graph) on a strip (05 §6.2).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct InsertRt {
    /// Document id.
    pub insert: InsertId,
    /// Graph instance index (`None`: the graph is unavailable; the insert passes through).
    pub instance: Option<u32>,
    /// Live bypass slot.
    pub slot_bypass: Option<SlotId>,
    /// Live dry/wet slot.
    pub slot_mix: Option<SlotId>,
    /// Document bypass.
    pub doc_bypass: bool,
    /// Document dry/wet.
    pub doc_mix: f32,
}

impl InsertRt {
    /// `(bypassed, mix)` of this frame (mix clamped to `[0, 1]`, non-finite → 0).
    #[must_use]
    pub fn values(&self, slots: &[SlotState]) -> (bool, f32) {
        let bypass = read_slot(slots, self.slot_bypass).map_or(self.doc_bypass, |v| v >= 0.5);
        let mix = read_slot(slots, self.slot_mix).unwrap_or(self.doc_mix);
        (
            bypass,
            if mix.is_finite() {
                mix.clamp(0.0, 1.0)
            } else {
                0.0
            },
        )
    }
}

/// Routing tables (indexed by strip, or by the `Span`s of `StripRt`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoutingTables {
    /// Parent strip per strip (`NO_PARENT` = master accumulator).
    pub parent: Box<[u16]>,
    /// All sends; strips index ranges.
    pub sends: Box<[SendRt]>,
    /// All inserts; strips index ranges.
    pub inserts: Box<[InsertRt]>,
    /// Scope mask index per strip (`u16::MAX` = none).
    pub scope: Box<[u16]>,
    /// Shared scope masks.
    pub scopes: Box<[ScopeMask]>,
    /// Ancestor groups per strip (05 §4.2 `ancestor_mask`).
    pub ancestors: Box<[StripBits]>,
    /// Descendants per strip (`descendant_mask`).
    pub descendants: Box<[StripBits]>,
    /// Buses each strip sends to (solo of a bus keeps its feeders running).
    pub send_targets: Box<[StripBits]>,
    /// Strips with `solo_safe`.
    pub solo_safe: StripBits,
    /// Bus strips.
    pub is_bus: StripBits,
    /// The master strip.
    pub is_master: StripBits,
}

impl RoutingTables {
    /// Empty tables for `n` top-level strips (no groups, sends, inserts or scopes).
    #[must_use]
    pub fn for_strips(n: usize) -> Self {
        Self {
            parent: vec![crate::program::NO_PARENT; n].into_boxed_slice(),
            scope: vec![u16::MAX; n].into_boxed_slice(),
            ancestors: vec![StripBits::default(); n].into_boxed_slice(),
            descendants: vec![StripBits::default(); n].into_boxed_slice(),
            send_targets: vec![StripBits::default(); n].into_boxed_slice(),
            ..Self::default()
        }
    }
}
