//! Strip and master meters (05 §6.4). Without the 09 D7 limiter there is no `LimiterMeter`; the
//! master reports pre-/post-epilogue values. CPU: computed inline in `Composite`; GPU:
//! workgroup partial sums into a meter buffer read back through a `lux_render::gpu::ReadbackRing`.
//!
//! **Owner:** mixer agent. M1d skeleton.

/// One strip's meter (05 §6.4). `color_avg` is linear RGB (f32 here; f16 on the wire).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct StripMeter {
    /// Mean luminance of the post-gain frame.
    pub mean: f32,
    /// Peak luminance.
    pub peak: f32,
    /// Average colour (drives Studio chip glow).
    pub color_avg: [f32; 3],
}

/// All meters of an epoch (preallocated; published through the Readback snapshot).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeterBlock {
    /// Per strip, program strip order.
    pub strips: Box<[StripMeter]>,
    /// Master before the epilogue.
    pub master_pre: StripMeter,
    /// Master after the epilogue (grand master, fade, flash, sanitize).
    pub master_post: StripMeter,
}

impl MeterBlock {
    /// Preallocate for `strips` strips (compile side).
    #[must_use]
    pub fn new(strips: usize) -> Self {
        Self {
            strips: vec![StripMeter::default(); strips].into_boxed_slice(),
            ..Self::default()
        }
    }
}
