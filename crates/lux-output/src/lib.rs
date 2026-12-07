//! # lux-output
//!
//! Output (04), M0 scope:
//!
//! * [`plan`]: `compile_output_plan` → [`OutputPlan`] (devices, packets, segments, colour
//!   programs) from the stage document, `PatchTable` and `PixelTable` (errata E4); ICs ws2811,
//!   ws2812b, sk6812_rgbw, generic_rgb8, generic_rgbw8; 170/128 px per universe, no split;
//!   diagnostics E0401–E0403, E0410.
//! * [`color_pass`]: runs `lux-color` over the plan's segments into [`EncodedBuffers`]
//!   (Render thread).
//! * [`frame`]: [`FrameOut`] and the triple-buffer frame bus (Render → Output).
//! * [`encode`]: Art-Net ArtDmx + ArtSync, sACN data + sync + stream-terminated, DDP with push.
//! * [`decode`]: decoders shared with `tools/lux-recv`.
//! * [`scheduler`]: Output thread loop: TimerQueue, FreeRun / FrameLocked (fixed offset), Burst
//!   pacing, armed/blackout overrides.
//! * [`net`]: UDP sockets, Linux `sendmmsg` with `send_to` fallback.
//!
//! **Owner:** output agent. Frame bus by Foundation; protocol encoders/decoders by the protocols agent.

pub mod color_pass;
pub mod decode;
pub mod encode;
pub mod frame;
pub mod net;
pub mod overlay;
pub mod plan;
pub mod scheduler;
pub mod test_pattern;

pub use color_pass::{install_black, run_color_pass};
pub use frame::{EncodedBuffers, FrameBusReader, FrameBusWriter, FrameOut, frame_bus};
pub use overlay::{AdaptiveOffset, OffsetEstimator, OutputCmd, OutputCmdReturn};
pub use plan::{
    DevicePlan, OutputPlan, OutputPlanner, PacketPlan, PlanCx, PlannerStats, Segment,
    compile_output_plan, resolve_layout,
};
pub use scheduler::{DeviceHealth, OutputCounters, OutputRtPackage, OutputScheduler};
