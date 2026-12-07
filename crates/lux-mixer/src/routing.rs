//! M1 routing tables of the `MixerProgram` (05 §4.3, §6.1–6.3): groups, buses, inserts, sends
//! and scope. The mixer owner adds the `MixOp` variants `Scope` / `Inserts` / `SendsPre` /
//! `Meter` and the `StripKind` variants `Group` / `Bus` when wiring these (see
//! M1d-interfaces §3.4); until then the tables are empty and the M0 ops run unchanged.
//!
//! **Owner:** mixer agent. M1d skeleton.

use lux_core::id::InsertId;
use lux_graph::GraphInstanceId;

/// Send tap point (05 §6.3).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum SendTap {
    /// Before inserts and gain.
    Pre,
    /// After gain (fused into `Composite`).
    #[default]
    Post,
}

/// Bus input accumulation mode (05 §6.3).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum SendAccum {
    /// Premultiplied add.
    #[default]
    Add,
    /// Per-channel max.
    Max,
    /// Normal-over in track order.
    Over,
}

/// One send of a strip.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SendRt {
    /// Destination bus strip index.
    pub bus: u16,
    /// Live amount slot (ParamTable index).
    pub slot_amount: u32,
    /// Tap point.
    pub tap: SendTap,
    /// Accumulation.
    pub accum: SendAccum,
}

/// One insert instance (Frame → Frame graph) on a strip.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct InsertRt {
    /// Document id.
    pub insert: InsertId,
    /// Graph instance (`GraphOwner::Insert`).
    pub instance: GraphInstanceId,
    /// Live bypass slot.
    pub slot_bypass: u32,
    /// Live dry/wet slot.
    pub slot_mix: u32,
}

/// Routing tables indexed by `StripRt` ranges.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoutingTables {
    /// Parent strip per strip (`u16::MAX` = master).
    pub parent: Box<[u16]>,
    /// All sends; strips index ranges.
    pub sends: Box<[SendRt]>,
    /// All inserts; strips index ranges.
    pub inserts: Box<[InsertRt]>,
    /// Scope mask per strip (`u16::MAX` = none), index into the scope-mask table.
    pub scope: Box<[u16]>,
}
