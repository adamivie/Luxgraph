//! # lux-output
//!
//! Output (04) and patching (09 Part C):
//!
//! * [`plan`]: `compile_output_plan` → [`OutputPlan`] (devices, packets, segments, colour
//!   programs, resolved runs) from the stage document, `PatchTable` and `PixelTable` (errata
//!   E4); ICs ws2811, ws2812b, sk6812_rgbw, generic_rgb8, generic_rgbw8; 170/128 px per
//!   universe or split pixels; `StartAddress` pins and `PortAlignment` (09 C.2); diagnostics
//!   E0400–E0410, S0806–S0809.
//! * [`address`]: the 09 C.3 `AddressMap` (pixel ↔ universe/channel, R18).
//! * [`guardrails`]: 09 C.5 guardrails S0806–S0809 with one-click fixes.
//! * [`controller_db`]: verified controller-model capabilities (S0808/S0809).
//! * [`color_order`]: the 09 C.4 colour-order wizard check.
//! * [`render_overlay`]: Render-side identify / test-pattern overlays (E13).
//! * [`color_pass`]: runs `lux-color` over the plan's segments into [`EncodedBuffers`]
//!   (Render thread): pass A (current estimate), the power limiter, pass B (encode).
//! * [`power`]: compiles the stage's power model into the plan (04 §6).
//! * [`frame`]: [`FrameOut`] and the triple-buffer frame bus (Render → Output).
//! * [`encode`]: Art-Net ArtDmx + ArtSync, sACN data + sync + stream-terminated, DDP with push.
//! * [`decode`]: decoders shared with `tools/lux-recv`.
//! * [`scheduler`]: Output thread loop: TimerQueue, FreeRun / FrameLocked (fixed offset), Burst
//!   pacing, armed/blackout overrides.
//! * [`net`]: UDP sockets, Linux `sendmmsg` with `send_to` fallback.
//!
//! **Owner:** output agent. Frame bus by Foundation; protocol encoders/decoders by the protocols agent.

pub mod address;
pub mod color_order;
pub mod color_pass;
pub mod controller_db;
pub mod decode;
pub mod encode;
pub mod frame;
pub mod guardrails;
pub mod net;
pub mod overlay;
pub mod plan;
pub mod power;
pub mod render_overlay;
pub mod scheduler;
pub mod test_pattern;

pub use color_pass::{ColorState, install_black, run_color_pass, run_color_pass_with};
pub use frame::{EncodedBuffers, FrameBusReader, FrameBusWriter, FrameOut, frame_bus};
pub use overlay::{AdaptiveOffset, OffsetEstimator, OutputCmd, OutputCmdReturn};
pub use plan::{
    DevicePlan, OutputPlan, OutputPlanner, PacketPlan, PlanCx, PlannerStats, PowerSrc, Segment,
    compile_output_plan, resolve_layout,
};
pub use scheduler::{DeviceHealth, OutputCounters, OutputRtPackage, OutputScheduler};
