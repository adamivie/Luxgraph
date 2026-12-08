//! # lux-core
//!
//! The foundation crate of LuxGraph. Everything here is dependency-light and shared by every
//! other crate (spine §13: `lux-core ← everything`).
//!
//! | Module | Content | Spec |
//! |---|---|---|
//! | [`id`] | `Id<T>` typed ULIDs, id kinds and aliases, `IdGen`, `IdMap` | 01 §5.1 |
//! | [`time`] | `MonoNs`, `DeltaNs`, `FrameIndex`, `Beats`, `Epoch`, `DocRev`, `Tick`, `SongTime` | 01 §4.1, 06 §3.1 |
//! | [`clock`] | `Clock`, `SystemClock`, `VirtualClock`, hybrid `sleep_until`, `FrameGrid`, `GridPacer` | 01 §4.3–4.4 |
//! | [`rt`] | thread classes and promotion, allocation guard, `rt_log!`, `FixedRing`, slots, control events, overrides, heartbeats, frame stats | 01 §3.2, §5.3, §9, §16.2, §17, §19 |
//! | [`mem`] | `AlignedBuf<T>` (64-byte aligned, fixed-size heap buffers for SoA columns and arenas) | 03 §8.1 |
//! | [`color`] | `LinColor` (linear RGBW + alpha) | 02 §3.1 |
//! | [`diag`] | `Diagnostic`, `Severity` | 01 §21 |
//! | [`process`] | process liveness by pid, host name (discovery files, project locks) | 01 §2.4, §11 |
//!
//! ## Real-time rules
//! Types in [`rt`] are allocation-free after construction. Anything reachable from the Render or
//! Output steady state must be called inside an [`rt::RtSection`] in tests (see
//! [`rt::alloc::RtGuardAlloc`]).

pub mod clock;
pub mod color;
pub mod diag;
pub mod id;
pub mod mem;
pub mod process;
pub mod rt;
pub mod time;

pub use clock::{Clock, FrameGrid, GridPacer, SystemClock, VirtualClock, sleep_until};
pub use color::LinColor;
pub use diag::{Diagnostic, Severity, SourceSpan};
pub use id::{Id, IdGen, IdMap, IdParseError};
pub use mem::AlignedBuf;
pub use time::{Beats, DeltaNs, DocRev, Epoch, FrameIndex, MonoNs, SongTime};
