//! [`LiveOp`]: non-undoable operations (01 §5.4). They never change the Document; Control
//! validates them, resolves paths to slots and turns them into `ControlEvent`s for Render.
//!
//! M1a carries the framework variants plus the transport / output subsets the engine already
//! supports. Clip / scene / perf / cue ops (05) and test patterns / scan mode (04) are added by
//! later waves; the enums are `#[non_exhaustive]`.

use lux_core::Epoch;
use lux_core::rt::event::{ControlEvent, SourceTag};
use lux_model::ParamPath;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::handler::CmdError;
use crate::path::DocPath;

/// A live operation (01 §5.4).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[non_exhaustive]
pub enum LiveOp {
    /// Set a live override.
    SetLive {
        /// Parameter.
        path: ParamPath,
        /// Value (canonical JSON of the param type).
        value: Value,
        /// Dezipper time (None = param default).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        smoothing_ms: Option<f32>,
    },
    /// Set from a normalised 0..1 control through the param curve.
    SetLiveNormalized {
        /// Parameter.
        path: ParamPath,
        /// 0..1.
        norm: f32,
    },
    /// Drop a live override (back to doc / automation).
    ReleaseLive {
        /// Parameter.
        path: ParamPath,
    },
    /// Drop all live overrides under `scope` (all if `None`).
    ReleaseAllLive {
        /// Scope.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<DocPath>,
    },
    /// Fire a trigger param.
    Trigger {
        /// Parameter.
        path: ParamPath,
    },
    /// Transport (06 §7.3 owns the full enum).
    Transport(TransportOp),
    /// Crossfader.
    Crossfader {
        /// 0..1.
        value: f32,
    },
    /// Output overrides (§16.2).
    Output(OutputOp),
    /// Panic (01 §16.3).
    Panic,
    /// Live → doc capture: one command batch for all captured params (01 §5.5).
    Capture {
        /// Scope.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<DocPath>,
        /// Undo label.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
}

/// Transport ops supported in M1 (subset of 06 §7.3; mirrors `TransportOpTag`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[non_exhaustive]
pub enum TransportOp {
    /// Play (from `from_secs` if given).
    Play {
        /// Start position, song seconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_secs: Option<f64>,
    },
    /// Stop.
    Stop,
    /// Continue.
    Continue,
    /// Locate.
    Locate {
        /// Song seconds.
        secs: f64,
    },
    /// Tempo.
    SetBpm {
        /// BPM.
        bpm: f64,
    },
    /// Tap tempo.
    TapTempo,
    /// Nudge.
    Nudge {
        /// Signed amount.
        amount: f64,
    },
    /// Loop on/off.
    SetLoop {
        /// On.
        on: bool,
    },
}

/// Output override ops (01 §16.2). Blackout / freeze / dim also write the `OutputOverrides`
/// atomics directly so they work while Render is stalled.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[non_exhaustive]
pub enum OutputOp {
    /// Arm outputs.
    Arm,
    /// Disarm outputs.
    Disarm,
    /// Blackout on/off.
    Blackout {
        /// On.
        on: bool,
    },
    /// Freeze on/off.
    Freeze {
        /// On.
        on: bool,
    },
    /// Master dimmer 0..1.
    MasterDim {
        /// Level.
        level: f32,
    },
}

/// Resolves a parameter path to its current slot and encodes values (implemented by the
/// engine over the current `CompiledShow`'s `ParamTable`).
pub trait SlotResolver {
    /// Convert `op` into Render events, stamped with `source` and the resolver's epoch.
    /// Ops that are not Render events (`Capture`, `Output` atomics) return an empty list and
    /// are handled by Control directly.
    ///
    /// # Errors
    /// [`CmdError::NotLive`] for unknown / non-live paths; validation errors for bad values.
    fn to_events(
        &self,
        op: &LiveOp,
        source: SourceTag,
        out: &mut Vec<ControlEvent>,
    ) -> Result<(), CmdError>;

    /// Epoch the resolver was built for.
    fn epoch(&self) -> Epoch;
}
