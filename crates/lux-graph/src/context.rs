//! Per-frame evaluation contexts (02 §8.3) and frame views.
//!
//! Frames are owned by `lux-render` (`lux_render::blend::Frame`, SoA f32 planes, premultiplied
//! linear RGBW + α); nodes see them through the borrowed [`FrameRef`]/[`FrameMut`] views
//! defined here so that `lux-graph` does not depend on `lux-render`.

use lux_core::rt::SlotState;
use lux_stage::{PixelSet, StageRt};

/// Time information for one frame (02 §8.3). `beat`/`bpm`/`beat_phase`/`playing` come from 06's
/// `TransportSnapshot` (errata E1).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct TimeInfo {
    /// Seconds since engine start (monotonic).
    pub show_t: f64,
    /// Seconds since the previous tick, clamped to `[0, 0.1]`.
    pub dt: f32,
    /// Unclamped dt.
    pub raw_dt: f32,
    /// Frame index.
    pub frame: u64,
    /// Transport beat position.
    pub beat: f64,
    /// Tempo.
    pub bpm: f32,
    /// `fract(beat)`.
    pub beat_phase: f32,
    /// Bar phase (4/4 in M0).
    pub bar_phase: f32,
    /// Seconds since this clip instance launched (M0: since load).
    pub clip_t: f64,
    /// Beats since launch.
    pub clip_beat: f64,
    /// Transport running.
    pub playing: bool,
    /// Time jump this frame (reset accumulators if needed).
    pub discontinuity: bool,
}

/// Shared per-frame context (02 §8.3; M0 without audio, GPU or trigger routing).
#[derive(Copy, Clone, Debug)]
pub struct FrameCtx<'a> {
    /// Time.
    pub time: TimeInfo,
    /// Stage (PixelTable).
    pub stage: &'a StageRt,
    /// `RtState.slots`: the single live-parameter store (errata E6).
    pub slots: &'a [SlotState],
}

/// Composed param values of one node (slice of the instance's `ParamBlock`).
#[derive(Copy, Clone, Debug)]
pub struct ParamView<'a> {
    values: &'a [f32],
}

impl<'a> ParamView<'a> {
    /// View over `values`.
    #[must_use]
    pub const fn new(values: &'a [f32]) -> Self {
        Self { values }
    }

    /// Scalar at slot offset `i` (0.0 if out of range — compile guarantees the layout).
    #[inline]
    #[must_use]
    pub fn f32(&self, i: usize) -> f32 {
        self.values.get(i).copied().unwrap_or(0.0)
    }

    /// Four consecutive values starting at `i` (colours, vectors).
    #[inline]
    #[must_use]
    pub fn vec4(&self, i: usize) -> [f32; 4] {
        [
            self.f32(i),
            self.f32(i + 1),
            self.f32(i + 2),
            self.f32(i + 3),
        ]
    }

    /// Raw values.
    #[must_use]
    pub const fn as_slice(&self) -> &'a [f32] {
        self.values
    }
}

/// Evaluation context of one node.
#[derive(Copy, Clone, Debug)]
pub struct EvalCtx<'a> {
    /// Frame context.
    pub fx: &'a FrameCtx<'a>,
    /// Params.
    pub params: ParamView<'a>,
    /// Node seed (graph seed mixed with node id).
    pub seed: u64,
    /// Pixels to write.
    pub domain: &'a PixelSet,
}

/// Read-only frame planes (each `len` long; premultiplied linear).
#[derive(Copy, Clone, Debug)]
pub struct FrameRef<'a> {
    /// Red.
    pub r: &'a [f32],
    /// Green.
    pub g: &'a [f32],
    /// Blue.
    pub b: &'a [f32],
    /// Explicit white request.
    pub w: &'a [f32],
    /// Alpha.
    pub a: &'a [f32],
}

/// Mutable frame planes.
#[derive(Debug)]
pub struct FrameMut<'a> {
    /// Red.
    pub r: &'a mut [f32],
    /// Green.
    pub g: &'a mut [f32],
    /// Blue.
    pub b: &'a mut [f32],
    /// Explicit white request.
    pub w: &'a mut [f32],
    /// Alpha.
    pub a: &'a mut [f32],
}

impl FrameRef<'_> {
    /// Pixel count.
    #[must_use]
    pub fn len(&self) -> usize {
        self.r.len()
    }

    /// True if empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.r.is_empty()
    }
}

impl FrameMut<'_> {
    /// Pixel count.
    #[must_use]
    pub fn len(&self) -> usize {
        self.r.len()
    }

    /// True if empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.r.is_empty()
    }

    /// Writes premultiplied `rgbwa` to pixel `i` (no-op if out of range).
    #[inline]
    pub fn set(&mut self, i: usize, rgbwa: [f32; 5]) {
        if i < self.r.len() {
            self.r[i] = rgbwa[0];
            self.g[i] = rgbwa[1];
            self.b[i] = rgbwa[2];
            self.w[i] = rgbwa[3];
            self.a[i] = rgbwa[4];
        }
    }

    /// Sets every pixel to transparent black.
    pub fn clear(&mut self) {
        for p in [
            &mut *self.r,
            &mut *self.g,
            &mut *self.b,
            &mut *self.w,
            &mut *self.a,
        ] {
            p.fill(0.0);
        }
    }
}
