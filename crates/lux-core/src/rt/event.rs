//! RT event payloads: [`SourceTag`] (errata E11), [`ControlEvent`] (01 §9, channels C3/C4),
//! [`TransportEvent`] (06 §7.3, errata E1) and [`RtEvent`] (Render → Control, C6).
//!
//! All are `Copy` and small; `ControlEvent` must stay ≤ 48 bytes (checked at compile time).

use serde::{Deserialize, Serialize};

use super::slot::SlotId;
use crate::time::{Epoch, FrameIndex};

/// Who produced a live value or action. Defined once here (errata E11); other crates
/// reference it and never re-declare it.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum SourceTag {
    /// Studio / remote UI.
    Ui,
    /// MIDI mapping.
    Midi,
    /// OSC mapping.
    Osc,
    /// HID device.
    Hid,
    /// Keyboard shortcut.
    Key,
    /// Generic API client.
    Api,
    /// AI agent (MCP).
    Agent,
    /// AI co-pilot.
    #[serde(rename = "copilot")]
    CoPilot,
    /// Auto-pilot (05).
    #[serde(rename = "autopilot")]
    AutoPilot,
    /// Cue list (05).
    Cue,
    /// Arrangement automation (06).
    Automation,
    /// Script / CLI (`--set`).
    Script,
}

/// Kind of API client (01 §6.5). Lives here, next to [`SourceTag`], so the mapping
/// [`ClientKind::default_source`] has a single home.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClientKind {
    /// Desktop Studio.
    Studio,
    /// Studio in a browser.
    StudioWeb,
    /// Show-mode Studio.
    StudioShow,
    /// Remote control surface.
    Remote,
    /// AI agent (MCP).
    Agent,
    /// AI co-pilot (in-process).
    #[serde(rename = "copilot")]
    CoPilot,
    /// OSC client.
    Osc,
    /// Script / CLI.
    Script,
}

impl ClientKind {
    /// Default [`SourceTag`] for live ops from this client kind (01 §6.5).
    #[must_use]
    pub const fn default_source(self) -> SourceTag {
        match self {
            Self::Studio | Self::StudioWeb | Self::StudioShow | Self::Remote => SourceTag::Ui,
            Self::Agent => SourceTag::Agent,
            Self::CoPilot => SourceTag::CoPilot,
            Self::Osc => SourceTag::Osc,
            Self::Script => SourceTag::Script,
        }
    }
}

/// Discriminant of a transport operation in its RT form (06 §7.3). Control resolves
/// markers/timecode to seconds before sending, so every op fits [`TransportEvent`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[repr(u8)]
pub enum TransportOpTag {
    /// Play from the current position (`value` ignored) — or, with `arg == 1`, from
    /// `value` seconds.
    Play,
    /// Stop.
    Stop,
    /// Continue from the current position.
    Continue,
    /// Locate to `value` song seconds.
    Locate,
    /// Set tempo to `value` BPM.
    SetBpm,
    /// Tap tempo (`value` ignored).
    TapTempo,
    /// Nudge: `value` = signed amount (fraction of a beat per second).
    Nudge,
    /// Loop on/off (`arg` = 0/1).
    SetLoop,
}

/// `Copy` payload of `ControlEvent::Transport` (06 §7.3: `{ op, secs, arg }`).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TransportEvent {
    /// Operation.
    pub op: TransportOpTag,
    /// Numeric operand (seconds, BPM, nudge amount; see [`TransportOpTag`]).
    pub value: f64,
    /// Small integer operand / flags.
    pub arg: u32,
    /// Producer.
    pub source: SourceTag,
}

impl TransportEvent {
    /// Event with no operands.
    #[must_use]
    pub const fn simple(op: TransportOpTag, source: SourceTag) -> Self {
        Self {
            op,
            value: 0.0,
            arg: 0,
            source,
        }
    }
}

/// Control/IO → Render event (01 §9). M0 variants; later milestones add `Clip`, `Scene`,
/// `Cue`, `Perf`, `Crossfader`, `Scan`, `MidiRaw`, `SetRelNorm` (hence `#[non_exhaustive]`).
///
/// Every slot-addressed event carries the epoch in which the slot was resolved; Render drops
/// events whose epoch differs from the current one (unless remappable via `slot_carry`).
#[derive(Copy, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ControlEvent {
    /// Set a live value (live override).
    SetSlot {
        /// Target slot.
        slot: SlotId,
        /// Value (`[f32; 4]` uniform encoding).
        value: [f32; 4],
        /// Dezipper time constant (0 = jump).
        smoothing_ms: f32,
        /// Producer.
        source: SourceTag,
        /// Epoch of slot resolution.
        epoch: Epoch,
    },
    /// Set a live value from a normalised 0..1 control (through the param curve).
    SetSlotNorm {
        /// Target slot.
        slot: SlotId,
        /// Normalised value.
        norm: f32,
        /// Producer.
        source: SourceTag,
        /// Epoch of slot resolution.
        epoch: Epoch,
    },
    /// Drop the live override of one slot.
    ReleaseSlot {
        /// Target slot.
        slot: SlotId,
        /// Epoch of slot resolution.
        epoch: Epoch,
    },
    /// Drop all live overrides.
    ReleaseAll,
    /// Value-only document edit fast path: writes `SlotState.doc_value`.
    SetDocValue {
        /// Target slot.
        slot: SlotId,
        /// New document value.
        value: [f32; 4],
        /// Epoch of slot resolution.
        epoch: Epoch,
    },
    /// Fire a trigger param.
    Trigger {
        /// Target slot.
        slot: SlotId,
        /// Epoch of slot resolution.
        epoch: Epoch,
    },
    /// Transport operation (drained at tick step 1a, errata E19).
    Transport(TransportEvent),
    /// Change the render rate (grid restarts at the next frame boundary).
    SetRate {
        /// New rate in Hz.
        hz: f32,
    },
    /// Panic (01 §16.3).
    Panic,
}

const _: () = assert!(
    size_of::<ControlEvent>() <= 48,
    "ControlEvent must be <= 48 B (01 §9)"
);

impl ControlEvent {
    /// True for events drained at tick step 1a (transport) rather than step 2.
    #[must_use]
    pub const fn is_transport(&self) -> bool {
        matches!(self, Self::Transport(_))
    }

    /// The epoch tag of slot-addressed events.
    #[must_use]
    pub const fn epoch(&self) -> Option<Epoch> {
        match self {
            Self::SetSlot { epoch, .. }
            | Self::SetSlotNorm { epoch, .. }
            | Self::ReleaseSlot { epoch, .. }
            | Self::SetDocValue { epoch, .. }
            | Self::Trigger { epoch, .. } => Some(*epoch),
            _ => None,
        }
    }
}

/// Render → Control notification (channel C6). M0 subset; `#[non_exhaustive]`.
#[derive(Copy, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum RtEvent {
    /// A `ShowSwap` was applied at the start of `frame`.
    SwapApplied {
        /// New epoch.
        epoch: Epoch,
        /// First frame of the epoch.
        frame: FrameIndex,
    },
    /// A node panicked and was quarantined for the rest of the epoch.
    NodeFault {
        /// Graph instance index in the show.
        instance: u32,
        /// Node index in the program.
        node: u32,
    },
    /// Render rate changed.
    RateChanged {
        /// New rate.
        hz: f32,
    },
    /// The transport position jumped.
    TransportRelocated {
        /// New song position in seconds.
        secs: f64,
    },
    /// Control events were discarded (stale epoch / bad slot) this frame.
    EventsDiscarded {
        /// Count.
        count: u32,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert!(size_of::<ControlEvent>() <= 48);
        assert_eq!(size_of::<SourceTag>(), 1);
    }

    #[test]
    fn source_tag_serde_names() {
        assert_eq!(
            serde_json::to_string(&SourceTag::CoPilot).unwrap(),
            "\"copilot\""
        );
        assert_eq!(serde_json::to_string(&SourceTag::Midi).unwrap(), "\"midi\"");
        assert_eq!(
            serde_json::to_string(&ClientKind::StudioWeb).unwrap(),
            "\"studio-web\""
        );
        assert_eq!(ClientKind::Remote.default_source(), SourceTag::Ui);
    }

    #[test]
    fn epoch_tag() {
        let e = ControlEvent::Trigger {
            slot: SlotId(1),
            epoch: Epoch(4),
        };
        assert_eq!(e.epoch(), Some(Epoch(4)));
        assert!(
            ControlEvent::Transport(TransportEvent::simple(
                TransportOpTag::Play,
                SourceTag::Script
            ))
            .is_transport()
        );
        assert_eq!(ControlEvent::Panic.epoch(), None);
    }
}
