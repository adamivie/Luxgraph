//! Real-time primitives shared by the Render, Output and Control threads.
//!
//! Everything in this module is allocation-free after construction and safe to touch from an
//! RT thread (01 §3.2). The pieces:
//!
//! | Item | Spec |
//! |---|---|
//! | [`thread`]: [`ThreadClass`], [`promote_current_thread`] | 01 §3.2 |
//! | [`os`]: per-OS backends, [`process_rt_setup`] | 01 §3.2, §3.3 |
//! | [`alloc`]: [`RtGuardAlloc`], [`RtSection`], `rt_section!` | 01 §19.4 |
//! | [`log`]: `rt_log!`, lock-free record ring, non-RT drainer | 01 §16.2 |
//! | [`ring`]: [`FixedRing`] | 01 §17 |
//! | [`slot`]: [`SlotId`], [`SlotState`], [`SlotTable`] | 01 §5.3 |
//! | [`event`]: [`SourceTag`], [`ControlEvent`], [`TransportEvent`], [`RtEvent`] | 01 §5.3, §9; errata E1/E11 |
//! | [`overrides`]: [`OutputOverrides`], [`FrameFlags`] | 01 §6 |
//! | [`heartbeat`]: [`Heartbeat`] | 01 §3.2 (Supervisor) |
//! | [`power`]: [`PsuMeter`] | 04 §6.5 |
//! | [`stats`]: [`FrameStats`] | 01 §16.1 |

pub mod alloc;
pub mod event;
pub mod heartbeat;
pub mod log;
pub mod os;
pub mod overrides;
pub mod power;
pub mod ring;
pub mod slot;
pub mod stats;
pub mod thread;

pub use alloc::{RtGuardAlloc, RtSection, RtUnchecked};
pub use event::{ClientKind, ControlEvent, RtEvent, SourceTag, TransportEvent, TransportOpTag};
pub use heartbeat::Heartbeat;
pub use os::{ProcessRtReport, process_rt_setup};
pub use overrides::{FrameFlags, OutputOverrides, StallPolicyRt};
pub use power::PsuMeter;
pub use ring::FixedRing;
pub use slot::{SlotId, SlotState, SlotTable, Smoothing};
pub use stats::{FrameStats, GPU_NONE, NodeTiming};
pub use thread::{PromotionResult, RtParams, ThreadClass, promote_current_thread};
