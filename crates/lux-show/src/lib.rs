//! # lux-show
//!
//! The show layer (06). M0 scope is the **single transport** (errata E1): internal source,
//! constant BPM, Play/Stop via CLI flags, and the [`TransportSnapshot`] that feeds 02's
//! `TimeInfo` (beat, bpm, beat_phase). Arrangement, session, recording and persistence beyond
//! the read-only loader arrive later.
//!
//! Render drives the transport once per tick (01 §8.1, errata E19):
//!
//! ```
//! use lux_core::rt::{SourceTag, TransportEvent, TransportOpTag};
//! use lux_core::time::MonoNs;
//! use lux_show::TransportState;
//!
//! let mut ts = TransportState::new(120.0);
//! let t = MonoNs(1_000_000_000);
//! // step 1a: drain transport events
//! ts.apply(&TransportEvent::simple(TransportOpTag::Play, SourceTag::Script), t);
//! // step 1b: advance to the frame's presentation time, then publish the snapshot
//! ts.advance(t);
//! let snap = ts.snapshot(t);
//! let time = snap.time_info(1.0, 1.0 / 60.0, 1.0 / 60.0, 60);
//! assert!(time.playing && time.discontinuity);
//! ```
//!
//! M1d skeleton: [`tap_tempo`] (mixer agent).
//!
//! **Owner:** show agent.

pub mod tap_tempo;
pub mod transport;

pub use transport::{
    ApplyOutcome, BarPos, PlayState, PlayStateTag, SourceState, TcSourceKind, TimeSig,
    TransportSnapshot, TransportSource, TransportState,
};
