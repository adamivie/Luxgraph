//! Mixer on the GPU (05 §4.5, M1d-interfaces §7): records a [`MixerProgram`] into the tick's
//! [`FrameEncoder`], after the graph instances and before the output download (D7).
//!
//! The control side stays on the CPU: [`MixerRt::update`] resolves the live values, solo
//! masks, clip launches and the fade-to-black ramp each tick, and [`MixerGpu::prepare`] turns
//! them into one uniform upload. [`GpuRecorder::record`] then walks the op list:
//!
//! | `MixOp` | GPU |
//! |---|---|
//! | `Clear` | lazy: the accumulator's first composite reads it as transparent black (the `fresh` kernel variants: no clear, no read); cleared only when nothing composites into it |
//! | `EvalTrack { out: Live }` | aliases the playing instance's exported frame (zero-copy) |
//! | `EvalTrack { out: Frame }` | buffer copy into the mixer-owned frame; folded away with the scope mask when only the strip's sends, meter and composite read the frame |
//! | `Scope` | mask kernel (all five planes × weight); folded: the readers apply it at load (the `masked` kernel variants, bit-identical) |
//! | `SendsPre` | composite kernel per pre send (`kernel(accum)`, amount, gain 1) |
//! | `Composite` | composite kernel per post send (`o·amount`, `i`), then the strip's blend |
//! | `Inserts` | per insert: the effect instance's kernels (recorded by the caller through an [`InsertRecorder`], reading the strip frame as its effect input), then the dry/wet lerp kernel |
//! | `MasterOut` | master meters (pre), epilogue kernel: grand master × fade → flash → sanitize (no limiter, 09 D7), master meters (post) |
//!
//! **Track preview taps** (M1c A2 E7): [`MixerGpu::record_tapped`] offers each wanted strip's
//! output planes to a [`GpuStripTap`] right before the strip's blend (where the CPU mixer calls
//! its [`crate::StripTap`]); the engine records a readback copy there.
//!
//! Every blend goes through the shared WGSL library [`lux_render::blend_gpu`], whose functions
//! mirror the CPU reference [`lux_render::blend::blend_pixel`] (same formulas, f32 math; the
//! frame planes are f16, so results agree to f16 precision).
//!
//! **Meters** (05 §6.4) are fused next to each strip's composite: one single-workgroup
//! reduction per contributing strip sums luminance, RGB and the peak of the strip's source
//! scaled by `o·i` into the meter buffer (exactly the CPU's `measure(src).scaled(o·i)`), and the
//! master is metered before and after the epilogue. The buffer is read back through a
//! `ReadbackRing` by the caller ([`MixerGpu::meter_buffer`], [`MixerGpu::decode_meters`]); the
//! means are formed on the CPU after the readback.
//!
//! Recording allocates nothing in our code: bind groups for every op and every candidate
//! source are created up front ([`MixerGpu::new`]).

use std::num::NonZeroU64;
use std::sync::Arc;

use lux_core::rt::SlotState;
use lux_render::blend_gpu::wgsl_library;
use lux_render::gpu::scope::capture;
use lux_render::gpu::{
    FrameEncoder, GpuContext, GpuFrame, GpuRecorder, GpuValidationError, UploadBelt, WarmGroup,
    Warmup,
};

use crate::exec::MixerRt;
use crate::meters::{MeterBlock, StripMeter};
use crate::program::{FrameSlot, MixOp, MixerProgram, Src};
use crate::routing::SendTap;

/// Uniform stride (WebGPU `minUniformBufferOffsetAlignment` upper bound).
const UNIFORM_STRIDE: u64 = 256;
/// Bytes of one composite uniform (`o`, `g`, `mode`, `n`).
const COMPOSITE_UNIFORM: u64 = 16;
/// Bytes of the epilogue uniform (`flash colour`, `gain`, `flash level`, `n`, pad).
const EPILOGUE_UNIFORM: u64 = 32;
/// Workgroup size of every mixer kernel.
const WORKGROUP: u32 = 256;
/// Bytes of the dry/wet lerp uniform (`t`, `n`, pad).
const LERP_UNIFORM: u64 = 16;
/// Bytes of a meter uniform (`k`, `slot`, `n`, pad).
const METER_UNIFORM: u64 = 16;
/// `f32`s per meter slot in the meter buffer: `Σluma, peak, Σr, Σg, Σb`, pad.
pub const METER_FLOATS: usize = 8;

const PRELUDE: &str = r"
fn lux_load(rgbw: vec2<u32>, a: f32) -> LuxPx {
    let rg = unpack2x16float(rgbw.x);
    let bw = unpack2x16float(rgbw.y);
    return LuxPx(vec4<f32>(rg.x, rg.y, bw.x, bw.y), a);
}

fn lux_pack(c: vec4<f32>) -> vec2<u32> {
    return lux_pack4(c);
}
";

const COMPOSITE_MAIN: &str = r"
struct Composite { o: f32, g: f32, mode: u32, n: u32 }
@group(0) @binding(0) var<storage, read_write> d_rgbw: array<vec2<u32>>;
@group(0) @binding(1) var<storage, read_write> d_a: array<f32>;
@group(0) @binding(2) var<storage, read> s_rgbw: array<vec2<u32>>;
@group(0) @binding(3) var<storage, read> s_a: array<f32>;
@group(0) @binding(4) var<uniform> u: Composite;

@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= u.n) { return; }
    let d = lux_load(d_rgbw[i], d_a[i]);
    let s = lux_load(s_rgbw[i], s_a[i]);
    let r = lux_blend(u.mode, d, s, u.o, u.g);
    d_rgbw[i] = lux_pack(r.c);
    d_a[i] = r.a;
}
";

const MASK_MAIN: &str = r"
@group(0) @binding(0) var<storage, read_write> rgbw: array<vec2<u32>>;
@group(0) @binding(1) var<storage, read_write> alpha: array<f32>;
@group(0) @binding(2) var<storage, read> weights: array<f32>;

@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= arrayLength(&weights) || i >= arrayLength(&alpha)) { return; }
    let k = weights[i];
    let p = lux_load(rgbw[i], alpha[i]);
    rgbw[i] = lux_pack(p.c * k);
    alpha[i] = p.a * k;
}
";

const LERP_MAIN: &str = r"
struct Lerp { t: f32, n: u32, pad0: u32, pad1: u32 }
@group(0) @binding(0) var<storage, read_write> d_rgbw: array<vec2<u32>>;
@group(0) @binding(1) var<storage, read_write> d_a: array<f32>;
@group(0) @binding(2) var<storage, read> s_rgbw: array<vec2<u32>>;
@group(0) @binding(3) var<storage, read> s_a: array<f32>;
@group(0) @binding(4) var<uniform> u: Lerp;

// Premultiplied dry/wet (05 §6.2): d + (s − d)·t on all five planes; t ≥ 1 is the wet copy
// (as on the CPU, which copies instead of interpolating).
@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= u.n) { return; }
    let s = lux_load(s_rgbw[i], s_a[i]);
    if (u.t >= 1.0) {
        d_rgbw[i] = lux_pack(s.c);
        d_a[i] = s.a;
        return;
    }
    let d = lux_load(d_rgbw[i], d_a[i]);
    d_rgbw[i] = lux_pack(d.c + (s.c - d.c) * u.t);
    d_a[i] = d.a + (s.a - d.a) * u.t;
}
";

/// Workgroups of a meter's first stage. Each sums a strided share of the pixels (pixel
/// `w·256 + li + j·METER_PARTS·256`, a fixed order, so the result is deterministic) into one
/// partial; `finish` then adds a slot's partials. A single workgroup looping over every pixel
/// ran on one GPU core, latency-bound: at 1 M pixels on lavapipe it took twice a full-frame
/// pass, and far longer than that on a real GPU. The kernels a meter rides on (a strip's
/// composite, the master epilogue) stride the same way, so their workgroup reductions cost
/// 256 per frame, not one per 256 pixels.
const METER_PARTS: u32 = 256;

/// The meters' first stage, shared by the standalone meter and the kernels it rides on.
const METER_STAGE: &str = r"
struct Meter { k: f32, slot: u32, n: u32, pad: u32 }

var<workgroup> w_sum: array<vec4<f32>, 256>;
var<workgroup> w_peak: array<f32, 256>;

fn meter_reduce(li: u32) {
    workgroupBarrier();
    for (var stride = 128u; stride > 0u; stride = stride / 2u) {
        if (li < stride) {
            w_sum[li] = w_sum[li] + w_sum[li + stride];
            w_peak[li] = max(w_peak[li], w_peak[li + stride]);
        }
        workgroupBarrier();
    }
}

/// One invocation's running meter sums.
struct MeterAcc { sum: vec4<f32>, peak: f32 }

fn meter_add(m: MeterAcc, c: vec4<f32>) -> MeterAcc {
    let l = lux_luma(c);
    return MeterAcc(m.sum + vec4<f32>(l, c.x, c.y, c.z), max(m.peak, l));
}

/// Stores workgroup `wg`'s partial of meter `m`. Every invocation of the workgroup calls it.
fn meter_store(li: u32, wg: u32, acc: MeterAcc, m: Meter) {
    // A previous store's read of w_sum[0] finishes before it is overwritten.
    workgroupBarrier();
    w_sum[li] = acc.sum;
    w_peak[li] = acc.peak;
    meter_reduce(li);
    if (li == 0u) {
        let at = (m.slot * METER_PARTSu + wg) * 2u;
        meter_parts[at] = w_sum[0];
        meter_parts[at + 1u] = vec4<f32>(w_peak[0], 0.0, 0.0, 0.0);
    }
}
";

const METER_MAIN: &str = r"
@group(0) @binding(0) var<storage, read> s_rgbw: array<vec2<u32>>;
@group(0) @binding(1) var<storage, read> s_a: array<f32>;
@group(0) @binding(2) var<storage, read_write> meters: array<vec4<f32>>;
@group(0) @binding(3) var<uniform> u: Meter;
/// Per slot, METER_PARTS × (Σ(luma, r, g, b), (peak, 0, 0, 0)).
@group(0) @binding(4) var<storage, read_write> meter_parts: array<vec4<f32>>;

METER_STAGE

// Stage 1 alone (a meter whose strip does not composite this tick), METER_PARTS workgroups.
@compute @workgroup_size(256)
fn main(
    @builtin(local_invocation_index) li: u32,
    @builtin(workgroup_id) wg: vec3<u32>,
) {
    var acc = MeterAcc(vec4<f32>(0.0), 0.0);
    for (var i = wg.x * 256u + li; i < u.n; i = i + METER_PARTSu * 256u) {
        acc = meter_add(acc, lux_load(s_rgbw[i], s_a[i]).c);
    }
    meter_store(li, wg.x, acc, u);
}

// Stage 2, one workgroup: the slot's partial sums, then the meter. Sums (not means) are
// written; the CPU divides by the pixel count after the readback.
@compute @workgroup_size(256)
fn finish(@builtin(local_invocation_index) li: u32) {
    var acc = vec4<f32>(0.0);
    var peak = 0.0;
    for (var w = li; w < METER_PARTSu; w = w + 256u) {
        let at = (u.slot * METER_PARTSu + w) * 2u;
        acc = acc + meter_parts[at];
        peak = max(peak, meter_parts[at + 1u].x);
    }
    w_sum[li] = acc;
    w_peak[li] = peak;
    meter_reduce(li);
    if (li == 0u) {
        let t = w_sum[0] * u.k;
        meters[u.slot * 2u] = vec4<f32>(t.x, w_peak[0] * u.k, t.y, t.z);
        meters[u.slot * 2u + 1u] = vec4<f32>(t.w, 0.0, 0.0, 0.0);
    }
}
";

/// A strip's composite with its meter's first stage on the source it already reads (one
/// read of the source instead of two). METER_PARTS workgroups stride over the pixels.
const COMPOSITE_METERED_MAIN: &str = r"
struct Composite { o: f32, g: f32, mode: u32, n: u32 }
@group(0) @binding(0) var<storage, read_write> d_rgbw: array<vec2<u32>>;
@group(0) @binding(1) var<storage, read_write> d_a: array<f32>;
@group(0) @binding(2) var<storage, read> s_rgbw: array<vec2<u32>>;
@group(0) @binding(3) var<storage, read> s_a: array<f32>;
@group(0) @binding(4) var<uniform> u: Composite;
@group(0) @binding(5) var<storage, read_write> meter_parts: array<vec4<f32>>;
@group(0) @binding(6) var<uniform> m: Meter;

METER_STAGE

@compute @workgroup_size(256)
fn main(
    @builtin(local_invocation_index) li: u32,
    @builtin(workgroup_id) wg: vec3<u32>,
) {
    var acc = MeterAcc(vec4<f32>(0.0), 0.0);
    for (var i = wg.x * 256u + li; i < u.n; i = i + METER_PARTSu * 256u) {
        let d = lux_load(d_rgbw[i], d_a[i]);
        let s = lux_load(s_rgbw[i], s_a[i]);
        acc = meter_add(acc, s.c);
        let r = lux_blend(u.mode, d, s, u.o, u.g);
        d_rgbw[i] = lux_pack(r.c);
        d_a[i] = r.a;
    }
    meter_store(li, wg.x, acc, m);
}
";

/// A zero the shader compiler cannot see through: the pixel count is below 2³¹, but only at
/// run time. Variants use it where the base kernel read a value back from memory, so the
/// arithmetic that follows is the same (no constant folding, no contraction across it).
const OPAQUE_ZERO: &str = "(u.n >> 31u)";

/// Kernel variants of the composite, metered composite and meter kernels (bit-exact with the
/// base kernel and the ops they replace):
///
/// * `masked` (binding `weights`): the source is the strip's playing instance with the scope
///   mask applied at load, exactly as the mask kernel wrote it into the strip frame (colour
///   through the f16 planes, α as stored) and the next kernel read it back. Replaces the
///   strip frame's copy and its mask pass (≈ 52 bytes per pixel per scoped strip).
/// * `fresh`: the destination is empty this tick (not written yet): it is read as transparent
///   black instead of being cleared and read back (≈ 24 bytes per pixel per accumulator).
fn kernel_variant(main: &str, masked: Option<u32>, fresh: bool) -> String {
    let mut s = main.to_owned();
    if fresh {
        s = s.replace(
            "lux_load(d_rgbw[i], d_a[i])",
            &format!("lux_load(vec2<u32>({OPAQUE_ZERO}), bitcast<f32>({OPAQUE_ZERO}))"),
        );
    }
    if let Some(b) = masked {
        s = s.replace(
            "lux_load(s_rgbw[i], s_a[i])",
            &format!("lux_masked(i, {OPAQUE_ZERO})"),
        );
        s.push_str(&format!(
            r"
@group(0) @binding({b}) var<storage, read> weights: array<f32>;

// The scope mask kernel's output, as the next kernel read it back from the strip frame.
fn lux_masked(i: u32, z: u32) -> LuxPx {{
    let k = weights[i];
    let p = lux_load(s_rgbw[i], s_a[i]);
    // Through memory in the base path; the opaque zero keeps the compiler from folding the
    // f16 round trip (or the α product) into the arithmetic that follows.
    let q = lux_pack(p.c * k) ^ vec2<u32>(z);
    return lux_load(q, bitcast<f32>(bitcast<u32>(p.a * k) ^ z));
}}
"
        ));
    }
    s
}

/// The master epilogue of one pixel: grand master × fade to black, the flash layer, then
/// sanitize.
const EPILOGUE_PX: &str = r"
struct Epilogue { flash: vec4<f32>, gain: f32, level: f32, n: u32, pad: u32 }

fn finite_or_zero(x: f32) -> f32 {
    let b = bitcast<u32>(x);
    if ((b & 0x7f800000u) == 0x7f800000u) { return 0.0; }
    return x;
}

fn epilogue_px(p: LuxPx, u: Epilogue) -> LuxPx {
    // Grand master × fade to black: colour only.
    var c = p.c * u.gain;
    var a = p.a;
    // Flash layer: Normal-over of the opaque flash colour at `level`.
    if (u.level > 0.0) {
        c = c * (1.0 - u.level) + u.flash * u.level;
        a = a * (1.0 - u.level) + u.level;
    }
    // Sanitize: NaN/Inf → 0, colour in [0, FRAME_MAX], α in [0, 1]. No limiter (09 D7).
    let s = vec4<f32>(
        clamp(finite_or_zero(c.x), 0.0, FRAME_MAX),
        clamp(finite_or_zero(c.y), 0.0, FRAME_MAX),
        clamp(finite_or_zero(c.z), 0.0, FRAME_MAX),
        clamp(finite_or_zero(c.w), 0.0, FRAME_MAX),
    );
    return LuxPx(s, clamp(finite_or_zero(a), 0.0, 1.0));
}
";

const EPILOGUE_MAIN: &str = r"
@group(0) @binding(0) var<storage, read_write> rgbw: array<vec2<u32>>;
@group(0) @binding(1) var<storage, read_write> alpha: array<f32>;
@group(0) @binding(2) var<uniform> u: Epilogue;

EPILOGUE_PX

@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= u.n) { return; }
    let r = epilogue_px(lux_load(rgbw[i], alpha[i]), u);
    rgbw[i] = lux_pack(r.c);
    alpha[i] = r.a;
}
";

/// The master epilogue with the master meters' first stage on its input (pre) and its output
/// (post): one pass over the master instead of three. METER_PARTS workgroups stride over the
/// pixels.
const EPILOGUE_METERED_MAIN: &str = r"
@group(0) @binding(0) var<storage, read_write> rgbw: array<vec2<u32>>;
@group(0) @binding(1) var<storage, read_write> alpha: array<f32>;
@group(0) @binding(2) var<uniform> u: Epilogue;
@group(0) @binding(3) var<storage, read_write> meter_parts: array<vec4<f32>>;
@group(0) @binding(4) var<uniform> pre: Meter;
@group(0) @binding(5) var<uniform> post: Meter;

EPILOGUE_PX
METER_STAGE

@compute @workgroup_size(256)
fn main(
    @builtin(local_invocation_index) li: u32,
    @builtin(workgroup_id) wg: vec3<u32>,
) {
    var before = MeterAcc(vec4<f32>(0.0), 0.0);
    var after = MeterAcc(vec4<f32>(0.0), 0.0);
    for (var i = wg.x * 256u + li; i < u.n; i = i + METER_PARTSu * 256u) {
        let p = lux_load(rgbw[i], alpha[i]);
        before = meter_add(before, p.c);
        let r = epilogue_px(p, u);
        // As the standalone meter read it: through the f16 planes.
        let packed = lux_pack(r.c);
        after = meter_add(after, lux_load(packed, r.a).c);
        rgbw[i] = packed;
        alpha[i] = r.a;
    }
    meter_store(li, wg.x, before, pre);
    meter_store(li, wg.x, after, post);
}
";

/// Errors of [`MixerGpu::new`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum MixerGpuError {
    /// Pipeline or resource creation failed validation (or the device is lost).
    #[error("mixer GPU resources: {0}")]
    Gpu(#[from] GpuValidationError),
    /// The program is malformed (see [`MixerProgram::validate`]).
    #[error("mixer program: {0}")]
    Program(#[from] crate::program::ProgramError),
    /// The frames given to [`MixerGpu::with_frames`] were not built for this program.
    #[error("{got} mixer frames for a program with {want}")]
    Frames {
        /// Frames given.
        got: usize,
        /// Frames the program needs.
        want: usize,
    },
    /// A scope mask does not have one weight per pixel (a scope never leaks: the show then
    /// runs on the CPU mixer, which silences the strip).
    #[error("scope {scope} has {got} weights for {want} pixels")]
    ScopeLength {
        /// Scope index.
        scope: u16,
        /// Weights.
        got: usize,
        /// Pixels.
        want: u32,
    },
}

/// Records insert effect instances for [`MixerGpu::record_with`] (implemented by the engine
/// over its GPU graph runtimes).
pub trait InsertRecorder {
    /// Records graph instance `instance` (an `Effect` graph) into `enc`. Its effect input must
    /// be bound to the mixer frame [`MixerProgram::insert_io`] names, and its output must land
    /// in its exported frame (`sources[instance]` of [`MixerGpu::new`]). Returns `false` if
    /// nothing was recorded; the insert then passes its input through (05 §6.2).
    fn record_insert(&mut self, instance: u32, enc: &mut FrameEncoder<'_>) -> bool;
}

/// [`InsertRecorder`] without effects: every insert passes its input through.
#[derive(Copy, Clone, Debug, Default)]
pub struct NoInserts;

impl InsertRecorder for NoInserts {
    fn record_insert(&mut self, _instance: u32, _enc: &mut FrameEncoder<'_>) -> bool {
        false
    }
}

/// Strip outputs for track preview taps on the GPU (M1c A2 E7, 07 §12.3), the counterpart of
/// the CPU's [`crate::StripTap`]: [`MixerGpu::record_tapped`] offers every wanted strip's
/// output at the point the CPU hands it to its tap (after inserts and scope, before the
/// strip's blend; the caller scales it by the strip's `opacity × intensity`).
pub trait GpuStripTap {
    /// `true` if `strip`'s output is wanted this tick (skips the call otherwise).
    fn wants(&self, strip: u16) -> bool;

    /// The output planes of `strip` (`len` pixels) as of this point of the encoder, or `None`
    /// when the strip produced nothing this tick (stopped, muted, solo-excluded). The tap
    /// records what it needs (a readback copy) into `enc`; the planes are only valid at this
    /// point of the command stream.
    fn record_strip(
        &mut self,
        strip: u16,
        planes: Option<(&wgpu::Buffer, &wgpu::Buffer)>,
        len: u32,
        enc: &mut FrameEncoder<'_>,
    );
}

/// [`GpuStripTap`] that wants nothing.
#[derive(Copy, Clone, Debug, Default)]
pub struct NoGpuTap;

impl GpuStripTap for NoGpuTap {
    fn wants(&self, _strip: u16) -> bool {
        false
    }

    fn record_strip(
        &mut self,
        _strip: u16,
        _planes: Option<(&wgpu::Buffer, &wgpu::Buffer)>,
        _len: u32,
        _enc: &mut FrameEncoder<'_>,
    ) {
    }
}

/// The mixer-owned frames of a program on the GPU (accumulators, scratch, bus inputs). Built
/// before the graph instances so insert effect graphs can bind their strip frame as input
/// ([`MixerFrames::get`]), then moved into [`MixerGpu::with_frames`].
#[derive(Debug)]
pub struct MixerFrames(Box<[GpuFrame]>);

impl MixerFrames {
    /// `program.frames` frames of `pixels` pixels (compile side).
    #[must_use]
    pub fn new(device: &wgpu::Device, program: &MixerProgram, pixels: u32) -> Self {
        Self(
            (0..program.frames)
                .map(|_| GpuFrame::new(device, pixels))
                .collect(),
        )
    }

    /// Frame `slot`.
    #[must_use]
    pub fn get(&self, slot: FrameSlot) -> Option<&GpuFrame> {
        self.0.get(slot.index())
    }

    /// Number of frames.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// True if the program has no frames.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

fn storage(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn uniform(binding: u32, size: u64) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: NonZeroU64::new(size),
        },
        count: None,
    }
}

/// The kernel `main` of `main` (with its bind group layout) and, when the source has one, its
/// second entry point `finish` on the same layout (the meter's reduction stage).
fn pipeline(
    device: &wgpu::Device,
    label: &str,
    main: &str,
    entries: &[wgpu::BindGroupLayoutEntry],
) -> (
    wgpu::ComputePipeline,
    wgpu::BindGroupLayout,
    Option<wgpu::ComputePipeline>,
) {
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries,
    });
    let (main, finish) = pipeline_on(device, label, main, &layout);
    (main, layout, finish)
}

/// [`pipeline`] on an existing bind group layout (a kernel variant binding the same groups).
fn pipeline_on(
    device: &wgpu::Device,
    label: &str,
    main: &str,
    layout: &wgpu::BindGroupLayout,
) -> (wgpu::ComputePipeline, Option<wgpu::ComputePipeline>) {
    let source = format!(
        "{}\n{}\n{PRELUDE}\n{}",
        lux_graph::wgsl::pack::PACK_WGSL,
        wgsl_library(),
        main.replace("METER_STAGE", METER_STAGE)
            .replace("EPILOGUE_PX", EPILOGUE_PX)
            .replace("METER_PARTSu", &format!("{METER_PARTS}u"))
            .replace("FRAME_MAX", &format!("{:.1}", crate::exec::FRAME_MAX))
    );
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    let has_finish = source.contains("fn finish(");
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let entry = |name: &str| {
        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(label),
            layout: Some(&pl),
            module: &module,
            entry_point: Some(name),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        })
    };
    (entry("main"), has_finish.then(|| entry("finish")))
}

fn whole(buffer: &wgpu::Buffer) -> wgpu::BindingResource<'_> {
    buffer.as_entire_binding()
}

/// Where a composite or meter dispatch reads from.
#[derive(Clone, Debug)]
enum DrawSrc {
    /// The strip's playing instance (bind groups per candidate instance, in `PlayRt` order).
    Live {
        strip: u16,
        instances: Box<[Option<u32>]>,
    },
    /// A mixer-owned frame.
    Frame(FrameSlot),
}

/// One composite dispatch.
#[derive(Debug)]
struct Draw {
    dst: FrameSlot,
    src: DrawSrc,
    /// Uniform slot.
    uniform: u32,
    /// Bind group per candidate source (`DrawSrc::Frame`: exactly one).
    groups: Box<[Option<wgpu::BindGroup>]>,
    /// The strip's meter (index into `MixerGpu::meter_draws`), which then rides on this
    /// composite: it reads the same source.
    meter: Option<u32>,
    /// Bind group per candidate source of the metered composite (with `meter`).
    metered: Box<[Option<wgpu::BindGroup>]>,
    /// The source is a strip frame whose copy and scope mask may be folded into this draw
    /// (see [`MixerGpu::fold_scopes`]): the masked composite's bind group per candidate of the
    /// strip's playing instances, then the masked metered composite's.
    masked: Box<[Option<wgpu::BindGroup>]>,
    masked_metered: Box<[Option<wgpu::BindGroup>]>,
}

/// One strip meter reduction (fused next to the strip's composite).
#[derive(Debug)]
struct MeterDraw {
    strip: u16,
    src: DrawSrc,
    /// Uniform slot.
    uniform: u32,
    /// Bind group per candidate source.
    groups: Box<[Option<wgpu::BindGroup>]>,
    /// The masked meter's bind group per candidate (as [`Draw::masked`]).
    masked: Box<[Option<wgpu::BindGroup>]>,
}

/// One insert of an `Inserts` op: the effect instance, then the dry/wet lerp.
#[derive(Debug)]
struct InsertDraw {
    strip: u16,
    io: FrameSlot,
    /// Index into `RoutingTables::inserts`.
    insert: usize,
    /// Effect graph instance.
    instance: u32,
    /// Uniform slot of the lerp.
    uniform: u32,
    /// Lerp bind group (`io` ← instance output).
    group: wgpu::BindGroup,
}

/// Master meters: before and after the epilogue.
#[derive(Debug)]
struct MasterMeters {
    pre: (u32, wgpu::BindGroup),
    post: (u32, wgpu::BindGroup),
    /// The epilogue with both meters' first stage.
    fused: wgpu::BindGroup,
}

/// A recorded op.
#[derive(Debug)]
enum GpuOp {
    Clear(FrameSlot),
    /// `EvalTrack { out: Live }`: the strip's source for the following draws.
    Live {
        strip: u16,
    },
    /// `EvalTrack { out: Frame }`: copy the playing instance into `frame`.
    Copy {
        strip: u16,
        frame: FrameSlot,
        instances: Box<[Option<u32>]>,
        /// The copy and the following mask may be folded into the frame's readers (every
        /// one of them has masked bind groups, [`MixerGpu::fold_scopes`]).
        fold: bool,
    },
    Mask {
        strip: u16,
        io: FrameSlot,
        group: wgpu::BindGroup,
        /// The scope's weights.
        weights: Option<wgpu::Buffer>,
    },
    Draw(u32),
    /// Index into `MixerGpu::meter_draws`.
    Meter(u32),
    /// Index into `MixerGpu::insert_draws`.
    Insert(u32),
    /// A strip's output where the CPU hands it to its [`crate::StripTap`] (before its blend):
    /// offered to the [`GpuStripTap`] of [`MixerGpu::record_tapped`].
    Tap {
        strip: u16,
        src: DrawSrc,
    },
    Master {
        acc: FrameSlot,
        group: wgpu::BindGroup,
        meters: Option<MasterMeters>,
    },
}

/// Per-draw decision made by [`MixerGpu::prepare`].
#[derive(Copy, Clone, Debug, Default)]
struct DrawState {
    run: bool,
}

/// Per-insert decision made by [`MixerGpu::prepare`].
#[derive(Copy, Clone, Debug, Default)]
struct InsertState {
    /// The effect runs (strip active, insert not bypassed).
    run: bool,
    /// Dry/wet amount of this tick.
    mix: f32,
}

/// A graph instance's exported frame planes (cheap `wgpu` handle clones).
#[derive(Clone, Debug)]
pub struct SourcePlanes {
    /// Packed RGBW plane.
    pub rgbw: wgpu::Buffer,
    /// α plane.
    pub alpha: wgpu::Buffer,
}

impl From<&GpuFrame> for SourcePlanes {
    fn from(f: &GpuFrame) -> Self {
        Self {
            rgbw: f.rgbw.clone(),
            alpha: f.alpha.clone(),
        }
    }
}

/// The mixer's GPU recorder (one per compiled show, moved to Render in the `ShowSwap`).
#[derive(Debug)]
pub struct MixerGpu {
    program: Arc<MixerProgram>,
    pixels: u32,
    frames: Box<[GpuFrame]>,
    empty: Box<[bool]>,
    sources: Box<[Option<SourcePlanes>]>,
    mask: wgpu::ComputePipeline,
    epilogue: wgpu::ComputePipeline,
    lerp: wgpu::ComputePipeline,
    meter: wgpu::ComputePipeline,
    meter_finish: wgpu::ComputePipeline,
    epilogue_metered: wgpu::ComputePipeline,
    uniforms: wgpu::Buffer,
    /// Meter sums, [`METER_FLOATS`] per slot: strips, then master pre and post (`None`: meters
    /// are off in the document).
    meter_buf: Option<wgpu::Buffer>,
    /// Per-tick upload of `staging` into `uniforms` (no `write_buffer` allocation per tick).
    belt: UploadBelt,
    staging: Box<[u8]>,
    ops: Box<[GpuOp]>,
    draws: Box<[Draw]>,
    draw_state: Box<[DrawState]>,
    meter_draws: Box<[MeterDraw]>,
    meter_state: Box<[DrawState]>,
    insert_draws: Box<[InsertDraw]>,
    insert_state: Box<[InsertState]>,
    /// Candidate index of each strip's playing source this tick (`None`: nothing plays or the
    /// strip is inactive).
    live: Box<[Option<usize>]>,
    /// Strips active this tick (solo/mute).
    active: Box<[bool]>,
    variants: Variants,
    /// Per mixer frame: this tick its copy and scope mask are folded into its readers, which
    /// read candidate `c` of the strip's playing instances through the masked variants.
    folded: Box<[Option<usize>]>,
    /// Folded scope masks and fresh accumulators on (default); off records the reference
    /// path (copy, mask, clear) they must match bit for bit ([`MixerGpu::set_kernel_variants`]).
    variants_on: bool,
}

/// Resources [`MixerGpu::fold_scopes`] binds.
#[derive(Clone, Copy)]
struct Folding<'a> {
    frames: &'a [GpuFrame],
    uniforms: &'a wgpu::Buffer,
    meter_buf: Option<&'a wgpu::Buffer>,
    parts: Option<&'a wgpu::Buffer>,
}

/// Resources and op lists produced by [`MixerGpu::build`].
struct Built {
    ops: Vec<GpuOp>,
    draws: Vec<Draw>,
    meter_draws: Vec<MeterDraw>,
    insert_draws: Vec<InsertDraw>,
    uniforms: wgpu::Buffer,
    meter_buf: Option<wgpu::Buffer>,
    mask: wgpu::ComputePipeline,
    epilogue: wgpu::ComputePipeline,
    lerp: wgpu::ComputePipeline,
    meter: wgpu::ComputePipeline,
    meter_finish: wgpu::ComputePipeline,
    epilogue_metered: wgpu::ComputePipeline,
    variants: Variants,
}

/// The mixer's kernels on one device: the sources are fixed, so they are created and executed
/// once per device ([`GpuContext::pipelines`], `lux_render::gpu::warm`) on the compile side,
/// shared by every [`MixerGpu`] built later, and never first used on Render.
#[derive(Debug)]
pub struct MixerPipelines {
    /// composite, lerp, mask, epilogue, meter (stage 1), composite + meter stage 1, epilogue +
    /// master meters' stage 1, meter (stage 2: `finish`).
    pipes: [wgpu::ComputePipeline; 8],
    layouts: Layouts,
    variants: Variants,
}

/// The [`kernel_variant`]s of the composite, metered composite and meter kernels.
#[derive(Clone, Debug)]
struct Variants {
    /// Composite by `[masked][fresh]` (`[0][0]` is the base kernel).
    composite: [[wgpu::ComputePipeline; 2]; 2],
    /// Metered composite by `[masked][fresh]` (`[0][0]` is the base kernel).
    composite_metered: [[wgpu::ComputePipeline; 2]; 2],
    /// Meter stage 1 on a masked source.
    meter_masked: wgpu::ComputePipeline,
}

/// Binding of the scope weights in the masked composite, metered composite and meter.
const MASKED_BINDING: [u32; 3] = [5, 7, 5];

impl MixerPipelines {
    /// `(label, main, layout entries)` of composite, lerp, mask, epilogue, meter, metered
    /// composite and metered epilogue.
    fn specs() -> [(&'static str, &'static str, Vec<wgpu::BindGroupLayoutEntry>); 7] {
        [
            (
                "lux.mixer.composite",
                COMPOSITE_MAIN,
                vec![
                    storage(0, false),
                    storage(1, false),
                    storage(2, true),
                    storage(3, true),
                    uniform(4, COMPOSITE_UNIFORM),
                ],
            ),
            (
                "lux.mixer.lerp",
                LERP_MAIN,
                vec![
                    storage(0, false),
                    storage(1, false),
                    storage(2, true),
                    storage(3, true),
                    uniform(4, LERP_UNIFORM),
                ],
            ),
            (
                "lux.mixer.mask",
                MASK_MAIN,
                vec![storage(0, false), storage(1, false), storage(2, true)],
            ),
            (
                "lux.mixer.epilogue",
                EPILOGUE_MAIN,
                vec![
                    storage(0, false),
                    storage(1, false),
                    uniform(2, EPILOGUE_UNIFORM),
                ],
            ),
            (
                "lux.mixer.meter",
                METER_MAIN,
                vec![
                    storage(0, true),
                    storage(1, true),
                    storage(2, false),
                    uniform(3, METER_UNIFORM),
                    storage(4, false),
                ],
            ),
            (
                "lux.mixer.composite_metered",
                COMPOSITE_METERED_MAIN,
                vec![
                    storage(0, false),
                    storage(1, false),
                    storage(2, true),
                    storage(3, true),
                    uniform(4, COMPOSITE_UNIFORM),
                    storage(5, false),
                    uniform(6, METER_UNIFORM),
                ],
            ),
            (
                "lux.mixer.epilogue_metered",
                EPILOGUE_METERED_MAIN,
                vec![
                    storage(0, false),
                    storage(1, false),
                    uniform(2, EPILOGUE_UNIFORM),
                    storage(3, false),
                    uniform(4, METER_UNIFORM),
                    uniform(5, METER_UNIFORM),
                ],
            ),
        ]
    }

    /// The device's set, created and warmed on first use (compile side; blocking then).
    ///
    /// # Errors
    /// [`GpuValidationError`] when a pipeline does not compile.
    pub fn shared(ctx: &GpuContext) -> Result<Arc<Self>, GpuValidationError> {
        ctx.pipelines(Self::new)
    }

    fn new(ctx: &GpuContext) -> Result<Self, GpuValidationError> {
        let device = &ctx.device;
        let specs = Self::specs();
        let made = capture(device, || {
            specs
                .each_ref()
                .map(|(label, main, entries)| pipeline(device, label, main, entries))
        })?;
        let [
            (composite, composite_l, _),
            (lerp, lerp_l, _),
            (mask, mask_l, _),
            (epilogue, epilogue_l, _),
            (meter, meter_l, meter_finish),
            (composite_metered, composite_metered_l, _),
            (epilogue_metered, epilogue_metered_l, _),
        ] = made;
        let Some(meter_finish) = meter_finish else {
            unreachable!("the meter source has a `finish` entry point")
        };
        // Kernel variants: fresh ones on the base layouts; masked ones with the weights.
        let with_weights = |i: usize| {
            let mut e = specs[[0, 5, 4][i]].2.clone();
            e.push(storage(MASKED_BINDING[i], true));
            e
        };
        let masked_entries = [with_weights(0), with_weights(1), with_weights(2)];
        let made = capture(device, || {
            let masked_l = masked_entries.each_ref().map(|e| {
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("lux.mixer.masked"),
                    entries: e,
                })
            });
            let v =
                |main: &str, i: usize, masked: bool, fresh: bool, base: &wgpu::BindGroupLayout| {
                    let (layout, m) = if masked {
                        (&masked_l[i], Some(MASKED_BINDING[i]))
                    } else {
                        (base, None)
                    };
                    pipeline_on(
                        device,
                        "lux.mixer.variant",
                        &kernel_variant(main, m, fresh),
                        layout,
                    )
                    .0
                };
            let comp =
                |masked: bool, fresh: bool| v(COMPOSITE_MAIN, 0, masked, fresh, &composite_l);
            let metered = |masked: bool, fresh: bool| {
                v(
                    COMPOSITE_METERED_MAIN,
                    1,
                    masked,
                    fresh,
                    &composite_metered_l,
                )
            };
            let variants = Variants {
                composite: [
                    [composite.clone(), comp(false, true)],
                    [comp(true, false), comp(true, true)],
                ],
                composite_metered: [
                    [composite_metered.clone(), metered(false, true)],
                    [metered(true, false), metered(true, true)],
                ],
                meter_masked: v(METER_MAIN, 2, true, false, &meter_l),
            };
            (variants, masked_l)
        })?;
        let (
            variants,
            [
                composite_masked_l,
                composite_metered_masked_l,
                meter_masked_l,
            ],
        ) = made;
        let set = Self {
            pipes: [
                composite,
                lerp,
                mask,
                epilogue,
                meter,
                composite_metered,
                epilogue_metered,
                meter_finish,
            ],
            layouts: Layouts {
                composite: composite_l,
                lerp: lerp_l,
                mask: mask_l,
                epilogue: epilogue_l,
                meter: meter_l,
                composite_metered: composite_metered_l,
                epilogue_metered: epilogue_metered_l,
                composite_masked: composite_masked_l,
                composite_metered_masked: composite_metered_masked_l,
                meter_masked: meter_masked_l,
            },
            variants,
        };
        // Executed once here with scratch bindings; a failed warm-up is counted on the context
        // (`warm_stats`) and leaves the pipelines valid.
        let layouts = [
            &set.layouts.composite,
            &set.layouts.lerp,
            &set.layouts.mask,
            &set.layouts.epilogue,
            &set.layouts.meter,
            &set.layouts.composite_metered,
            &set.layouts.epilogue_metered,
            &set.layouts.meter,
        ];
        let meter_spec = &specs[4];
        let mut w = Warmup::new(ctx);
        let recorded = set
            .pipes
            .iter()
            .zip(layouts)
            .zip(specs.iter().chain([meter_spec]))
            .try_for_each(|((p, layout), (_, _, entries))| {
                w.compute(p, &[WarmGroup::scratch(layout, entries)])
            });
        // The variants, on scratch bindings of their layouts.
        let v = &set.variants;
        let l = &set.layouts;
        let recorded = recorded.and_then(|()| {
            [
                (&v.composite[0][1], &l.composite, &specs[0].2),
                (&v.composite[1][0], &l.composite_masked, &masked_entries[0]),
                (&v.composite[1][1], &l.composite_masked, &masked_entries[0]),
                (
                    &v.composite_metered[0][1],
                    &l.composite_metered,
                    &specs[5].2,
                ),
                (
                    &v.composite_metered[1][0],
                    &l.composite_metered_masked,
                    &masked_entries[1],
                ),
                (
                    &v.composite_metered[1][1],
                    &l.composite_metered_masked,
                    &masked_entries[1],
                ),
                (&v.meter_masked, &l.meter_masked, &masked_entries[2]),
            ]
            .into_iter()
            .try_for_each(|(p, layout, entries)| {
                w.compute(p, &[WarmGroup::scratch(layout, entries)])
            })
        });
        if recorded.is_ok() {
            let _ = w.run();
        }
        Ok(set)
    }
}

/// Bind group layouts of the mixer kernels.
#[derive(Debug)]
struct Layouts {
    composite: wgpu::BindGroupLayout,
    lerp: wgpu::BindGroupLayout,
    mask: wgpu::BindGroupLayout,
    epilogue: wgpu::BindGroupLayout,
    meter: wgpu::BindGroupLayout,
    composite_metered: wgpu::BindGroupLayout,
    epilogue_metered: wgpu::BindGroupLayout,
    /// The masked variants' layouts (the base layout and the scope weights).
    composite_masked: wgpu::BindGroupLayout,
    composite_metered_masked: wgpu::BindGroupLayout,
    meter_masked: wgpu::BindGroupLayout,
}

/// A uniform binding of `size` bytes at uniform slot `slot`.
fn uniform_at(uniforms: &wgpu::Buffer, slot: u32, size: u64) -> wgpu::BindingResource<'_> {
    wgpu::BindingResource::Buffer(wgpu::BufferBinding {
        buffer: uniforms,
        offset: u64::from(slot) * UNIFORM_STRIDE,
        size: NonZeroU64::new(size),
    })
}

/// A bind group of `(binding, resource)` entries.
fn bind_group(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::BindGroupLayout,
    entries: &[wgpu::BindingResource<'_>],
) -> wgpu::BindGroup {
    let entries: Vec<wgpu::BindGroupEntry<'_>> = entries
        .iter()
        .enumerate()
        .map(|(i, r)| wgpu::BindGroupEntry {
            binding: u32::try_from(i).unwrap_or(u32::MAX),
            resource: r.clone(),
        })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &entries,
    })
}

/// Writes four little-endian words at uniform slot `slot` of `staging`.
fn write_words(staging: &mut [u8], slot: u32, words: [u32; 4]) {
    let at = slot as usize * UNIFORM_STRIDE as usize;
    if let Some(dst) = staging.get_mut(at..at + 16) {
        for (c, w) in dst.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *c = w.to_le_bytes();
        }
    }
}

impl MixerGpu {
    /// Builds the mixer-owned frames, the uniform buffer and every bind group on the device's
    /// shared, warmed [`MixerPipelines`] (compile side; blocking). `sources[i]` is graph instance `i`'s exported frame (`None`:
    /// not on the GPU; strips playing it are silent here, inserts running it pass through).
    /// `pixels` must match the frames.
    ///
    /// # Errors
    /// [`MixerGpuError`].
    pub fn new(
        ctx: &GpuContext,
        program: Arc<MixerProgram>,
        pixels: u32,
        sources: Vec<Option<SourcePlanes>>,
    ) -> Result<Self, MixerGpuError> {
        let frames = MixerFrames::new(&ctx.device, &program, pixels);
        Self::with_frames(ctx, program, pixels, sources, frames)
    }

    /// [`new`](Self::new) with mixer frames built beforehand ([`MixerFrames::new`] for the same
    /// program and pixel count), so insert effect instances could bind them as inputs.
    ///
    /// # Errors
    /// [`MixerGpuError`].
    pub fn with_frames(
        ctx: &GpuContext,
        program: Arc<MixerProgram>,
        pixels: u32,
        sources: Vec<Option<SourcePlanes>>,
        frames: MixerFrames,
    ) -> Result<Self, MixerGpuError> {
        program.validate()?;
        if frames.len() != usize::from(program.frames) {
            return Err(MixerGpuError::Frames {
                got: frames.len(),
                want: usize::from(program.frames),
            });
        }
        for (i, m) in program.routing.scopes.iter().enumerate() {
            if m.weights.len() != pixels as usize {
                return Err(MixerGpuError::ScopeLength {
                    scope: u16::try_from(i).unwrap_or(u16::MAX),
                    got: m.weights.len(),
                    want: pixels,
                });
            }
        }
        let frames = frames.0;
        let device = &ctx.device;
        let pipelines = MixerPipelines::shared(ctx)?;
        let built = capture(device, || {
            Self::build(device, &pipelines, &program, &sources, &frames)
        })?;
        let n_frames = frames.len();
        let strips = program.strips.len();
        let staging = vec![0u8; usize::try_from(built.uniforms.size()).unwrap_or(0)];
        Ok(Self {
            pixels,
            empty: vec![true; n_frames].into_boxed_slice(),
            frames,
            sources: sources.into_boxed_slice(),
            mask: built.mask,
            epilogue: built.epilogue,
            lerp: built.lerp,
            meter: built.meter,
            meter_finish: built.meter_finish,
            epilogue_metered: built.epilogue_metered,
            belt: UploadBelt::new(device, UploadBelt::footprint(built.uniforms.size()), 1),
            staging: staging.into_boxed_slice(),
            uniforms: built.uniforms,
            meter_buf: built.meter_buf,
            ops: built.ops.into_boxed_slice(),
            draw_state: vec![DrawState::default(); built.draws.len()].into_boxed_slice(),
            draws: built.draws.into_boxed_slice(),
            meter_state: vec![DrawState::default(); built.meter_draws.len()].into_boxed_slice(),
            meter_draws: built.meter_draws.into_boxed_slice(),
            insert_state: vec![InsertState::default(); built.insert_draws.len()].into_boxed_slice(),
            insert_draws: built.insert_draws.into_boxed_slice(),
            live: vec![None; strips].into_boxed_slice(),
            active: vec![false; strips].into_boxed_slice(),
            variants: built.variants,
            folded: vec![None; n_frames].into_boxed_slice(),
            variants_on: true,
            program,
        })
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one linear walk of the op list building its GPU resources"
    )]
    fn build(
        device: &wgpu::Device,
        pipelines: &MixerPipelines,
        program: &MixerProgram,
        sources: &[Option<SourcePlanes>],
        frames: &[GpuFrame],
    ) -> Built {
        let [
            _composite,
            lerp,
            mask,
            epilogue,
            meter,
            _composite_metered,
            epilogue_metered,
            meter_finish,
        ] = pipelines.pipes.clone();
        let layouts = &pipelines.layouts;
        let meters_on = program.master.meters;
        let strips = program.strips.len();

        // Uniform slot 0 is the epilogue; every other dispatch gets its own slot.
        let mut next_uniform: u32 = 1;
        let mut alloc_uniform = || {
            let u = next_uniform;
            next_uniform = next_uniform.saturating_add(1);
            u
        };
        let mut draws: Vec<Draw> = Vec::new();
        let mut meter_draws: Vec<MeterDraw> = Vec::new();
        let mut insert_draws: Vec<InsertDraw> = Vec::new();
        let mut ops: Vec<GpuOp> = Vec::new();
        let mut scope_bufs: Vec<(usize, wgpu::Buffer)> = Vec::new();
        let mut live_src: Option<(u16, Box<[Option<u32>]>)> = None;
        let instances_of = |strip: u16| -> Box<[Option<u32>]> {
            program
                .strips
                .get(usize::from(strip))
                .and_then(|s| s.play.as_ref())
                .map(|p| p.instances.iter().copied().collect())
                .unwrap_or_default()
        };
        for op in &program.ops {
            match *op {
                MixOp::Clear { acc } => ops.push(GpuOp::Clear(acc)),
                MixOp::EvalTrack { strip, out } => match out {
                    Src::Live => {
                        live_src = Some((strip, instances_of(strip)));
                        ops.push(GpuOp::Live { strip });
                    }
                    Src::Frame(frame) => {
                        live_src = None;
                        ops.push(GpuOp::Copy {
                            strip,
                            frame,
                            instances: instances_of(strip),
                            fold: false,
                        });
                    }
                },
                MixOp::Scope { strip, io, scope } => {
                    // `with_frames` checked every mask length.
                    let (Some(_), Some(w)) = (
                        frames.get(io.index()),
                        program.routing.scopes.get(usize::from(scope)),
                    ) else {
                        continue;
                    };
                    let si = usize::from(scope);
                    if !scope_bufs.iter().any(|(i, _)| *i == si) {
                        let bytes: Vec<u8> =
                            w.weights.iter().flat_map(|x| x.to_le_bytes()).collect();
                        let buf = wgpu::util::DeviceExt::create_buffer_init(
                            device,
                            &wgpu::util::BufferInitDescriptor {
                                label: Some("lux.mixer.scope"),
                                contents: &bytes,
                                usage: wgpu::BufferUsages::STORAGE,
                            },
                        );
                        scope_bufs.push((si, buf));
                    }
                    ops.push(GpuOp::Mask {
                        strip,
                        io,
                        group: Self::mask_group(device, &layouts.mask, frames, io, &scope_bufs, si),
                        weights: scope_bufs
                            .iter()
                            .find(|(i, _)| *i == si)
                            .map(|(_, b)| b.clone()),
                    });
                }
                MixOp::Inserts { strip, io, .. } => {
                    let Some(s) = program.strips.get(usize::from(strip)) else {
                        continue;
                    };
                    let range = s.inserts.range();
                    for (k, ins) in program
                        .routing
                        .inserts
                        .get(range.clone())
                        .unwrap_or_default()
                        .iter()
                        .enumerate()
                    {
                        // An insert without a GPU instance passes through, as on the CPU.
                        let Some(instance) = ins.instance else {
                            continue;
                        };
                        if sources
                            .get(instance as usize)
                            .and_then(Option::as_ref)
                            .is_none()
                            || frames.get(io.index()).is_none()
                        {
                            continue;
                        }
                        let k32 = u32::try_from(insert_draws.len()).unwrap_or(u32::MAX);
                        insert_draws.push(InsertDraw {
                            strip,
                            io,
                            insert: range.start + k,
                            instance,
                            uniform: alloc_uniform(),
                            // Placeholder; rebuilt with the uniform buffer below.
                            group: Self::empty_group(device),
                        });
                        ops.push(GpuOp::Insert(k32));
                    }
                }
                MixOp::SendsPre { strip, src } | MixOp::Composite { strip, src, .. } => {
                    let Some(s) = program.strips.get(usize::from(strip)) else {
                        continue;
                    };
                    let src_of =
                        || match src {
                            Src::Frame(f) => Some(DrawSrc::Frame(f)),
                            Src::Live => live_src.as_ref().filter(|(st, _)| *st == strip).map(
                                |(st, inst)| DrawSrc::Live {
                                    strip: *st,
                                    instances: inst.clone(),
                                },
                            ),
                        };
                    let sends = program
                        .routing
                        .sends
                        .get(s.sends.range())
                        .unwrap_or_default();
                    let pre = matches!(op, MixOp::SendsPre { .. });
                    let tap = if pre { SendTap::Pre } else { SendTap::Post };
                    for send in sends.iter().filter(|x| x.tap == tap) {
                        if let Some(ds) = src_of() {
                            let k = u32::try_from(draws.len()).unwrap_or(u32::MAX);
                            draws.push(Draw {
                                dst: send.frame,
                                src: ds,
                                uniform: alloc_uniform(),
                                groups: Box::new([]),
                                meter: None,
                                metered: Box::new([]),
                                masked: Box::new([]),
                                masked_metered: Box::new([]),
                            });
                            ops.push(GpuOp::Draw(k));
                        }
                    }
                    if let MixOp::Composite { dst, .. } = *op
                        && let Some(ds) = src_of()
                    {
                        ops.push(GpuOp::Tap {
                            strip,
                            src: ds.clone(),
                        });
                        let mut meter = None;
                        if meters_on && usize::from(strip) < strips {
                            let m = u32::try_from(meter_draws.len()).unwrap_or(u32::MAX);
                            meter_draws.push(MeterDraw {
                                strip,
                                src: ds.clone(),
                                uniform: alloc_uniform(),
                                groups: Box::new([]),
                                masked: Box::new([]),
                            });
                            ops.push(GpuOp::Meter(m));
                            meter = Some(m);
                        }
                        let k = u32::try_from(draws.len()).unwrap_or(u32::MAX);
                        draws.push(Draw {
                            dst,
                            src: ds,
                            uniform: alloc_uniform(),
                            groups: Box::new([]),
                            meter,
                            metered: Box::new([]),
                            masked: Box::new([]),
                            masked_metered: Box::new([]),
                        });
                        ops.push(GpuOp::Draw(k));
                    }
                }
                MixOp::MasterOut { acc, .. } => {
                    if frames.get(acc.index()).is_none() {
                        continue;
                    }
                    let meters = meters_on.then(|| {
                        let pre = alloc_uniform();
                        let post = alloc_uniform();
                        (pre, post)
                    });
                    ops.push(GpuOp::Master {
                        acc,
                        group: Self::empty_group(device),
                        meters: meters.map(|(pre, post)| MasterMeters {
                            pre: (pre, Self::empty_group(device)),
                            post: (post, Self::empty_group(device)),
                            fused: Self::empty_group(device),
                        }),
                    });
                }
            }
        }
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lux.mixer.uniforms"),
            size: u64::from(next_uniform) * UNIFORM_STRIDE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let meter_buf = meters_on.then(|| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lux.mixer.meters"),
                size: ((strips + 2) * METER_FLOATS * 4) as u64,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });

        // The meters' first-stage partial sums: METER_PARTS (2 vec4 each) per slot (strips,
        // then master pre and post).
        let parts = meters_on.then(|| {
            let per_slot = u64::from(METER_PARTS);
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lux.mixer.meter_parts"),
                size: (strips as u64 + 2) * per_slot * 2 * 16,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        });

        // Bind groups that need the uniform / meter buffers.
        let planes = |src: &DrawSrc, cand: usize| -> Option<(wgpu::Buffer, wgpu::Buffer)> {
            match src {
                DrawSrc::Frame(f) => frames
                    .get(f.index())
                    .map(|x| (x.rgbw.clone(), x.alpha.clone())),
                DrawSrc::Live { instances, .. } => {
                    let inst = (*instances.get(cand)?)?;
                    let p = sources.get(inst as usize)?.as_ref()?;
                    Some((p.rgbw.clone(), p.alpha.clone()))
                }
            }
        };
        let candidates = |src: &DrawSrc| match src {
            DrawSrc::Frame(_) => 1,
            DrawSrc::Live { instances, .. } => instances.len(),
        };
        for op in &mut ops {
            if let GpuOp::Master { acc, group, meters } = op
                && let Some(f) = frames.get(acc.index())
            {
                *group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("lux.mixer.epilogue"),
                    layout: &layouts.epilogue,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: whole(&f.rgbw),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: whole(&f.alpha),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: uniform_at(&uniforms, 0, EPILOGUE_UNIFORM),
                        },
                    ],
                });
                if let (Some(m), Some(mb), Some(parts)) =
                    (meters.as_mut(), meter_buf.as_ref(), parts.as_ref())
                {
                    for (slot, g) in [&mut m.pre, &mut m.post] {
                        *g = bind_group(
                            device,
                            "lux.mixer.meter",
                            &layouts.meter,
                            &[
                                whole(&f.rgbw),
                                whole(&f.alpha),
                                whole(mb),
                                uniform_at(&uniforms, *slot, METER_UNIFORM),
                                whole(parts),
                            ],
                        );
                    }
                    m.fused = bind_group(
                        device,
                        "lux.mixer.epilogue_metered",
                        &layouts.epilogue_metered,
                        &[
                            whole(&f.rgbw),
                            whole(&f.alpha),
                            uniform_at(&uniforms, 0, EPILOGUE_UNIFORM),
                            whole(parts),
                            uniform_at(&uniforms, m.pre.0, METER_UNIFORM),
                            uniform_at(&uniforms, m.post.0, METER_UNIFORM),
                        ],
                    );
                }
            }
        }
        for d in &mut draws {
            let Some(dst) = frames.get(d.dst.index()) else {
                continue;
            };
            d.groups = (0..candidates(&d.src))
                .map(|c| {
                    let (rgbw, alpha) = planes(&d.src, c)?;
                    if rgbw == dst.rgbw {
                        return None;
                    }
                    Some(bind_group(
                        device,
                        "lux.mixer.composite",
                        &layouts.composite,
                        &[
                            whole(&dst.rgbw),
                            whole(&dst.alpha),
                            whole(&rgbw),
                            whole(&alpha),
                            uniform_at(&uniforms, d.uniform, COMPOSITE_UNIFORM),
                        ],
                    ))
                })
                .collect();
            let meter_uniform = d
                .meter
                .and_then(|m| meter_draws.get(m as usize))
                .map(|m| m.uniform);
            if let (Some(mu), Some(parts)) = (meter_uniform, parts.as_ref()) {
                d.metered = (0..candidates(&d.src))
                    .map(|c| {
                        let (rgbw, alpha) = planes(&d.src, c)?;
                        if rgbw == dst.rgbw {
                            return None;
                        }
                        Some(bind_group(
                            device,
                            "lux.mixer.composite_metered",
                            &layouts.composite_metered,
                            &[
                                whole(&dst.rgbw),
                                whole(&dst.alpha),
                                whole(&rgbw),
                                whole(&alpha),
                                uniform_at(&uniforms, d.uniform, COMPOSITE_UNIFORM),
                                whole(parts),
                                uniform_at(&uniforms, mu, METER_UNIFORM),
                            ],
                        ))
                    })
                    .collect();
            }
        }
        if let (Some(mb), Some(parts)) = (meter_buf.as_ref(), parts.as_ref()) {
            for m in &mut meter_draws {
                m.groups = (0..candidates(&m.src))
                    .map(|c| {
                        let (rgbw, alpha) = planes(&m.src, c)?;
                        Some(bind_group(
                            device,
                            "lux.mixer.meter",
                            &layouts.meter,
                            &[
                                whole(&rgbw),
                                whole(&alpha),
                                whole(mb),
                                uniform_at(&uniforms, m.uniform, METER_UNIFORM),
                                whole(parts),
                            ],
                        ))
                    })
                    .collect();
            }
        }
        for d in &mut insert_draws {
            // Both exist: checked when the draw was created.
            let (Some(io), Some(Some(src))) =
                (frames.get(d.io.index()), sources.get(d.instance as usize))
            else {
                continue;
            };
            d.group = bind_group(
                device,
                "lux.mixer.lerp",
                &layouts.lerp,
                &[
                    whole(&io.rgbw),
                    whole(&io.alpha),
                    whole(&src.rgbw),
                    whole(&src.alpha),
                    uniform_at(&uniforms, d.uniform, LERP_UNIFORM),
                ],
            );
        }
        Self::fold_scopes(
            device,
            layouts,
            &mut ops,
            &mut draws,
            &mut meter_draws,
            &insert_draws,
            sources,
            Folding {
                frames,
                uniforms: &uniforms,
                meter_buf: meter_buf.as_ref(),
                parts: parts.as_ref(),
            },
        );
        Built {
            ops,
            draws,
            meter_draws,
            insert_draws,
            uniforms,
            meter_buf,
            mask,
            epilogue,
            lerp,
            meter,
            meter_finish,
            epilogue_metered,
            variants: pipelines.variants.clone(),
        }
    }

    /// Scoped strips whose frame only feeds the strip's own sends, meter and composite (no
    /// insert after the scope, nothing else writes it before it is recycled): their
    /// `Copy` + `Mask` may be folded into those readers, which then read the playing instance
    /// through the masked kernel variants. Builds the masked bind groups and marks the copy.
    /// Recording decides per tick ([`MixerGpu::record_tapped`]); the result is bit-identical.
    #[allow(clippy::too_many_arguments, reason = "the build's parts it fills in")]
    fn fold_scopes(
        device: &wgpu::Device,
        layouts: &Layouts,
        ops: &mut [GpuOp],
        draws: &mut [Draw],
        meter_draws: &mut [MeterDraw],
        insert_draws: &[InsertDraw],
        sources: &[Option<SourcePlanes>],
        f: Folding<'_>,
    ) {
        for j in 0..ops.len() {
            let (strip, io, instances) = match ops.get(j) {
                Some(GpuOp::Copy {
                    strip,
                    frame,
                    instances,
                    ..
                }) => (*strip, *frame, instances.clone()),
                _ => continue,
            };
            let weights = match ops.get(j + 1) {
                Some(GpuOp::Mask {
                    strip: s,
                    io: m,
                    weights: Some(w),
                    ..
                }) if *s == strip && *m == io => w.clone(),
                _ => continue,
            };
            // The frame's life after the mask: until it is copied into or cleared again.
            let mut readers: (Vec<usize>, Vec<usize>) = (Vec::new(), Vec::new());
            let mut ok = true;
            for op in ops.iter().skip(j + 2) {
                match op {
                    GpuOp::Copy { frame, .. } | GpuOp::Clear(frame) if *frame == io => break,
                    GpuOp::Insert(k) => {
                        ok &= insert_draws.get(*k as usize).is_none_or(|d| d.io != io);
                    }
                    GpuOp::Master { acc, .. } => ok &= *acc != io,
                    GpuOp::Draw(k) => {
                        if let Some(d) = draws.get(*k as usize) {
                            ok &= d.dst != io;
                            if matches!(d.src, DrawSrc::Frame(x) if x == io) {
                                readers.0.push(*k as usize);
                            }
                        }
                    }
                    GpuOp::Meter(k) => {
                        if let Some(m) = meter_draws.get(*k as usize)
                            && matches!(m.src, DrawSrc::Frame(x) if x == io)
                        {
                            readers.1.push(*k as usize);
                        }
                    }
                    _ => {}
                }
            }
            if !ok {
                continue;
            }
            let planes: Vec<Option<&SourcePlanes>> = instances
                .iter()
                .map(|i| i.and_then(|i| sources.get(i as usize)?.as_ref()))
                .collect();
            let per_candidate = |make: &dyn Fn(&SourcePlanes) -> Option<wgpu::BindGroup>| {
                planes
                    .iter()
                    .map(|p| make((*p)?))
                    .collect::<Box<[Option<wgpu::BindGroup>]>>()
            };
            for &k in &readers.0 {
                let Some(d) = draws.get(k) else { continue };
                let Some(dst) = f.frames.get(d.dst.index()) else {
                    ok = false;
                    break;
                };
                fn base<'a>(
                    dst: &'a GpuFrame,
                    p: &'a SourcePlanes,
                    u: &'a wgpu::Buffer,
                    slot: u32,
                ) -> Vec<wgpu::BindingResource<'a>> {
                    vec![
                        whole(&dst.rgbw),
                        whole(&dst.alpha),
                        whole(&p.rgbw),
                        whole(&p.alpha),
                        uniform_at(u, slot, COMPOSITE_UNIFORM),
                    ]
                }
                let masked = per_candidate(&|p| {
                    let mut e = base(dst, p, f.uniforms, d.uniform);
                    e.push(whole(&weights));
                    Some(bind_group(
                        device,
                        "lux.mixer.composite_masked",
                        &layouts.composite_masked,
                        &e,
                    ))
                });
                let meter_uniform = d
                    .meter
                    .and_then(|m| meter_draws.get(m as usize))
                    .map(|m| m.uniform);
                let masked_metered = match (meter_uniform, f.parts) {
                    (Some(mu), Some(parts)) => per_candidate(&|p| {
                        let mut e = base(dst, p, f.uniforms, d.uniform);
                        e.push(whole(parts));
                        e.push(uniform_at(f.uniforms, mu, METER_UNIFORM));
                        e.push(whole(&weights));
                        Some(bind_group(
                            device,
                            "lux.mixer.composite_metered_masked",
                            &layouts.composite_metered_masked,
                            &e,
                        ))
                    }),
                    _ => Box::new([]),
                };
                if let Some(d) = draws.get_mut(k) {
                    d.masked = masked;
                    d.masked_metered = masked_metered;
                }
            }
            for &k in &readers.1 {
                let (Some(m), Some(mb), Some(parts)) = (meter_draws.get(k), f.meter_buf, f.parts)
                else {
                    ok = false;
                    break;
                };
                let masked = per_candidate(&|p| {
                    Some(bind_group(
                        device,
                        "lux.mixer.meter_masked",
                        &layouts.meter_masked,
                        &[
                            whole(&p.rgbw),
                            whole(&p.alpha),
                            whole(mb),
                            uniform_at(f.uniforms, m.uniform, METER_UNIFORM),
                            whole(parts),
                            whole(&weights),
                        ],
                    ))
                });
                if let Some(m) = meter_draws.get_mut(k) {
                    m.masked = masked;
                }
            }
            if ok && let Some(GpuOp::Copy { fold, .. }) = ops.get_mut(j) {
                *fold = true;
            }
        }
    }

    fn mask_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        frames: &[GpuFrame],
        io: FrameSlot,
        scope_bufs: &[(usize, wgpu::Buffer)],
        scope: usize,
    ) -> wgpu::BindGroup {
        match (
            frames.get(io.index()),
            scope_bufs.iter().find(|(i, _)| *i == scope),
        ) {
            (Some(f), Some((_, buf))) => bind_group(
                device,
                "lux.mixer.scope",
                layout,
                &[whole(&f.rgbw), whole(&f.alpha), whole(buf)],
            ),
            _ => Self::empty_group(device),
        }
    }

    /// A bind group with no entries, swapped for the real one before use.
    fn empty_group(device: &wgpu::Device) -> wgpu::BindGroup {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("lux.mixer.empty"),
            entries: &[],
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lux.mixer.empty"),
            layout: &layout,
            entries: &[],
        })
    }

    /// The program this recorder was built for.
    #[must_use]
    pub fn program(&self) -> &Arc<MixerProgram> {
        &self.program
    }

    /// The master output frame (valid after the tick's submission).
    #[must_use]
    pub fn output(&self) -> Option<&GpuFrame> {
        self.frames.get(self.program.out.index())
    }

    /// Mixer-owned frame `slot`.
    #[must_use]
    pub fn frame(&self, slot: FrameSlot) -> Option<&GpuFrame> {
        self.frames.get(slot.index())
    }

    /// Instance `i`'s exported frame as given to [`new`](Self::new).
    #[must_use]
    pub fn source(&self, i: u32) -> Option<&SourcePlanes> {
        self.sources.get(i as usize)?.as_ref()
    }

    /// The meter buffer to read back after the tick's submission (`None`: meters are off).
    /// Decode it with [`decode_meters`](Self::decode_meters).
    #[must_use]
    pub fn meter_buffer(&self) -> Option<&wgpu::Buffer> {
        self.meter_buf.as_ref()
    }

    /// Bytes of the meter buffer (0 when meters are off).
    #[must_use]
    pub fn meter_bytes(&self) -> u64 {
        self.meter_buf.as_ref().map_or(0, wgpu::Buffer::size)
    }

    /// Decodes a readback of [`meter_buffer`](Self::meter_buffer) into `out` (strip order of
    /// the program; `out` must have been sized for it). Means are the read sums divided by the
    /// pixel count, exactly as the CPU meter. RT-safe (no allocation).
    pub fn decode_meters(&self, bytes: &[u8], out: &mut MeterBlock) {
        let n = f64::from(self.pixels.max(1));
        let slot = |i: usize| -> StripMeter {
            let at = i * METER_FLOATS * 4;
            let Some(b) = bytes.get(at..at + METER_FLOATS * 4) else {
                return StripMeter::default();
            };
            let mut f = [0.0f32; METER_FLOATS];
            for (x, c) in f.iter_mut().zip(b.as_chunks::<4>().0) {
                *x = f32::from_le_bytes(*c);
            }
            let mean = |s: f32| (f64::from(s) / n) as f32;
            StripMeter {
                mean: mean(f[0]),
                peak: f[1],
                color_avg: [mean(f[2]), mean(f[3]), mean(f[4])],
            }
        };
        let strips = self.program.strips.len();
        for (i, m) in out.strips.iter_mut().enumerate().take(strips) {
            *m = slot(i);
        }
        out.master_pre = slot(strips);
        out.master_post = slot(strips + 1);
    }

    /// Writes this tick's uniforms from the control state of `rt` (after
    /// [`MixerRt::update`] with the same `slots`). `rt` must run the same program. Staged in a
    /// preallocated [`UploadBelt`] slot and copied at the start of `record` (call it in the same
    /// tick); no allocation in our code. RT-safe apart from the wgpu calls (driver scope).
    #[allow(
        clippy::too_many_lines,
        reason = "one walk over the program mirroring `build`"
    )]
    pub fn prepare(&mut self, queue: &wgpu::Queue, rt: &MixerRt, slots: &[SlotState]) {
        let program = Arc::clone(&self.program);
        let program = &*program;
        let masks = rt.masks();
        let values = rt.values();
        for (strip, (live, active)) in self.live.iter_mut().zip(self.active.iter_mut()).enumerate()
        {
            let Ok(s16) = u16::try_from(strip) else { break };
            *live = None;
            *active = masks.active.get(s16);
            let Some(s) = program.strips.get(strip) else {
                continue;
            };
            if !*active {
                continue;
            }
            if let (Some(play), Some(inst)) = (&s.play, rt.playing_instance(s16)) {
                *live = play.instances.iter().position(|x| *x == Some(inst));
            }
        }
        let gains = |strip: u16| {
            let v = values.get(usize::from(strip)).copied().unwrap_or_default();
            if v.flash {
                (1.0, 1.0, v)
            } else {
                (v.opacity, v.intensity, v)
            }
        };
        let n = self.pixels;
        // Composite draws: walk the program ops alongside the draws they produced (same order
        // as `build`).
        let mut k = 0usize;
        let mut live_strip: Option<u16> = None;
        for op in &program.ops {
            match *op {
                MixOp::EvalTrack { strip, out } => {
                    live_strip = (out == Src::Live).then_some(strip);
                }
                MixOp::SendsPre { strip, src } | MixOp::Composite { strip, src, .. } => {
                    if src == Src::Live && live_strip != Some(strip) {
                        continue;
                    }
                    let Some(s) = program.strips.get(usize::from(strip)) else {
                        continue;
                    };
                    let (o, i, v) = gains(strip);
                    let active = masks.active.get(strip);
                    let sends = program
                        .routing
                        .sends
                        .get(s.sends.range())
                        .unwrap_or_default();
                    let pre = matches!(op, MixOp::SendsPre { .. });
                    let tap = if pre { SendTap::Pre } else { SendTap::Post };
                    for send in sends.iter().filter(|x| x.tap == tap) {
                        let amount = send.amount(slots);
                        let (run, so, sg) = if pre {
                            (active && amount > 0.0, amount, 1.0)
                        } else {
                            (active && o > 0.0 && amount > 0.0, o * amount, i)
                        };
                        if let (Some(st), Some(d)) = (self.draw_state.get_mut(k), self.draws.get(k))
                        {
                            st.run = run;
                            let mode = u32::from(send.kernel().index());
                            write_words(
                                &mut self.staging,
                                d.uniform,
                                [so.to_bits(), sg.to_bits(), mode, n],
                            );
                        }
                        k += 1;
                    }
                    if let MixOp::Composite { .. } = *op {
                        let run = masks.contributes.get(strip) && o > 0.0;
                        if let (Some(st), Some(d)) = (self.draw_state.get_mut(k), self.draws.get(k))
                        {
                            st.run = run;
                            let mode = u32::from(v.blend.index());
                            write_words(
                                &mut self.staging,
                                d.uniform,
                                [o.to_bits(), i.to_bits(), mode, n],
                            );
                        }
                        k += 1;
                    }
                }
                MixOp::MasterOut { strip, .. } => {
                    let v = values.get(usize::from(strip)).copied().unwrap_or_default();
                    let m = &program.master;
                    let gain = v.intensity * rt.ftb_gain();
                    let level = if v.flash && m.flash_level > 0.0 {
                        m.flash_level
                    } else {
                        0.0
                    };
                    let c = m.flash_color;
                    write_words(
                        &mut self.staging,
                        0,
                        [
                            c[0].to_bits(),
                            c[1].to_bits(),
                            c[2].to_bits(),
                            c[3].to_bits(),
                        ],
                    );
                    if let Some(dst) = self.staging.get_mut(16..32) {
                        for (b, w) in dst.as_chunks_mut::<4>().0.iter_mut().zip([
                            gain.to_bits(),
                            level.to_bits(),
                            n,
                            0,
                        ]) {
                            *b = w.to_le_bytes();
                        }
                    }
                }
                _ => {}
            }
        }
        // Meters: the CPU meters `measure(src).scaled(o·i)` of every contributing strip.
        let strips = u32::try_from(program.strips.len()).unwrap_or(u32::MAX);
        for (m, st) in self.meter_draws.iter().zip(self.meter_state.iter_mut()) {
            let (o, i, _) = gains(m.strip);
            st.run = masks.contributes.get(m.strip);
            let k = o * i;
            write_words(
                &mut self.staging,
                m.uniform,
                [k.to_bits(), u32::from(m.strip), n, 0],
            );
        }
        for op in &*self.ops {
            if let GpuOp::Master {
                meters: Some(mm), ..
            } = op
            {
                write_words(
                    &mut self.staging,
                    mm.pre.0,
                    [1.0f32.to_bits(), strips, n, 0],
                );
                write_words(
                    &mut self.staging,
                    mm.post.0,
                    [1.0f32.to_bits(), strips.saturating_add(1), n, 0],
                );
            }
        }
        // Inserts: the effect runs unless the strip is inactive or the insert bypassed; the
        // lerp uses this tick's dry/wet.
        for (d, st) in self.insert_draws.iter().zip(self.insert_state.iter_mut()) {
            let (bypass, mix) = program
                .routing
                .inserts
                .get(d.insert)
                .map_or((true, 0.0), |ins| ins.values(slots));
            st.run = masks.active.get(d.strip) && !bypass;
            st.mix = mix;
            write_words(&mut self.staging, d.uniform, [mix.to_bits(), n, 0, 0]);
        }
        self.belt.begin();
        let used = self.staging.len();
        if let Some(bytes) = self.staging.get(..used) {
            // Copied into `uniforms` at the start of `record` (same tick).
            self.belt.stage(queue, &self.uniforms, bytes);
        }
    }

    /// Effect instances whose insert runs this tick (as of the last
    /// [`prepare`](Self::prepare)): the caller evaluates their control part before recording.
    pub fn running_inserts(&self) -> impl Iterator<Item = u32> + '_ {
        self.insert_draws
            .iter()
            .zip(self.insert_state.iter())
            .filter(|(_, st)| st.run)
            .map(|(d, _)| d.instance)
    }

    /// Whether graph instance `i` is an insert effect of this program (recorded by the mixer
    /// through the [`InsertRecorder`], never on its own).
    #[must_use]
    pub fn is_insert_instance(&self, i: u32) -> bool {
        self.insert_draws.iter().any(|d| d.instance == i)
    }

    /// Strip meter `m` on its own (its composite did not run): the partial sums over every
    /// pixel of candidate `c`, then their reduction into the slot.
    fn meter_alone(&self, enc: &mut FrameEncoder<'_>, m: usize, c: usize) {
        let Some(d) = self.meter_draws.get(m) else {
            return;
        };
        if self.is_folded(&d.src) {
            // Stage 2 binds no source: the frame's own group serves it.
            if let (Some(Some(g)), Some(Some(finish))) = (d.masked.get(c), d.groups.first()) {
                Self::dispatch(enc, &self.variants.meter_masked, g, METER_PARTS);
                Self::dispatch(enc, &self.meter_finish, finish, 1);
            }
        } else if let Some(Some(g)) = d.groups.get(c) {
            Self::dispatch(enc, &self.meter, g, METER_PARTS);
            Self::dispatch(enc, &self.meter_finish, g, 1);
        }
    }

    /// Records the reference path (strip frame copy + scope mask kernel, accumulator clears)
    /// instead of the folded / fresh kernel variants, which must produce the same bits
    /// (tests; default on).
    #[doc(hidden)]
    pub fn set_kernel_variants(&mut self, on: bool) {
        self.variants_on = on;
    }

    /// Whether `src` is a strip frame folded this tick (read through the masked variants).
    fn is_folded(&self, src: &DrawSrc) -> bool {
        matches!(src, DrawSrc::Frame(f) if self.folded.get(f.index()).copied().flatten().is_some())
    }

    /// Composite `k` from candidate `cand` into its destination, carrying strip meter `meter`
    /// when it is this draw's (one read of the source for both). An empty destination is read
    /// as transparent black (the `fresh` variants) instead of being cleared first; with no
    /// bind group for `cand` the destination is only cleared, as before. Returns whether
    /// anything was dispatched.
    fn composite_with(
        &mut self,
        enc: &mut FrameEncoder<'_>,
        k: usize,
        cand: usize,
        meter: Option<(usize, usize)>,
    ) -> bool {
        let Some(d) = self.draws.get(k) else {
            return false;
        };
        let Some(mut fresh) = self.empty.get(d.dst.index()).copied() else {
            return false;
        };
        if fresh && !self.variants_on {
            // The reference path: clear, then composite onto the cleared frame.
            let dst = d.dst;
            self.touch(enc, dst);
            fresh = false;
        }
        let Some(d) = self.draws.get(k) else {
            return false;
        };
        let masked = self.is_folded(&d.src);
        let (groups, metered) = if masked {
            (&d.masked, &d.masked_metered)
        } else {
            (&d.groups, &d.metered)
        };
        let v = &self.variants;
        let (mi, fi) = (usize::from(masked), usize::from(fresh));
        let fused = meter.filter(|&(m, c)| c == cand && d.meter == u32::try_from(m).ok());
        let finish = fused.and_then(|(m, c)| {
            let x = self.meter_draws.get(m)?;
            // Stage 2 binds no source: a folded frame's own group serves it.
            x.groups.get(if masked { 0 } else { c })?.as_ref()
        });
        let dispatched = if let (Some(Some(g)), Some(finish)) = (metered.get(cand), finish) {
            Self::dispatch(enc, &v.composite_metered[mi][fi], g, METER_PARTS);
            Self::dispatch(enc, &self.meter_finish, finish, 1);
            true
        } else if let Some(Some(g)) = groups.get(cand) {
            let groups_x = self.pixels.div_ceil(WORKGROUP);
            Self::dispatch(enc, &v.composite[mi][fi], g, groups_x);
            if let Some((m, c)) = meter {
                self.meter_alone(enc, m, c);
            }
            true
        } else {
            false
        };
        let dst = d.dst;
        if dispatched {
            if let Some(e) = self.empty.get_mut(dst.index()) {
                *e = false;
            }
        } else {
            self.touch(enc, dst);
        }
        dispatched
    }

    fn dispatch(
        enc: &mut FrameEncoder<'_>,
        pipeline: &wgpu::ComputePipeline,
        group: &wgpu::BindGroup,
        groups_x: u32,
    ) {
        if groups_x == 0 {
            return;
        }
        enc.dispatch_groups(pipeline, &[group], [groups_x, 1, 1], None);
    }

    /// Clears `slot` before its first write this tick.
    fn touch(&mut self, enc: &mut FrameEncoder<'_>, slot: FrameSlot) -> bool {
        let i = slot.index();
        let (Some(e), Some(f)) = (self.empty.get_mut(i), self.frames.get(i)) else {
            return false;
        };
        if *e {
            enc.clear_buffer(&f.rgbw);
            enc.clear_buffer(&f.alpha);
            *e = false;
        }
        true
    }

    fn is_empty(&self, slot: FrameSlot) -> bool {
        self.empty.get(slot.index()).is_none_or(|e| *e)
    }

    /// The planes of candidate `cand` of `src` (see [`candidate`](Self::candidate)).
    fn planes_of(&self, src: &DrawSrc, cand: usize) -> Option<(&wgpu::Buffer, &wgpu::Buffer)> {
        match src {
            DrawSrc::Frame(f) => self.frames.get(f.index()).map(|x| (&x.rgbw, &x.alpha)),
            DrawSrc::Live { instances, .. } => {
                let inst = (*instances.get(cand)?)?;
                let p = self.sources.get(inst as usize)?.as_ref()?;
                Some((&p.rgbw, &p.alpha))
            }
        }
    }

    /// The candidate bind group of a source this tick (`None`: no source).
    fn candidate(&self, src: &DrawSrc, live_ok: bool) -> Option<usize> {
        match src {
            DrawSrc::Frame(f) => match self.folded.get(f.index()).copied().flatten() {
                Some(c) => Some(c),
                None => (!self.is_empty(*f)).then_some(0),
            },
            DrawSrc::Live { strip, .. } => self
                .live
                .get(usize::from(*strip))
                .copied()
                .flatten()
                .filter(|_| live_ok),
        }
    }

    /// Records the mixer into `enc` like [`GpuRecorder::record`], running insert effects
    /// through `inserts` (see [`InsertRecorder`]). Call after [`prepare`](Self::prepare) in the
    /// same tick. RT-safe: no allocation in our code.
    pub fn record_with(&mut self, enc: &mut FrameEncoder<'_>, inserts: &mut dyn InsertRecorder) {
        self.record_tapped(enc, inserts, &mut NoGpuTap);
    }

    /// [`record_with`](Self::record_with), offering each strip `taps` wants to it at the
    /// point the CPU mixer hands it to its [`crate::StripTap`] (see [`GpuStripTap`]).
    /// RT-safe: no allocation in our code.
    #[allow(
        clippy::too_many_lines,
        reason = "one match over the recorded op kinds"
    )]
    pub fn record_tapped(
        &mut self,
        enc: &mut FrameEncoder<'_>,
        inserts: &mut dyn InsertRecorder,
        taps: &mut dyn GpuStripTap,
    ) {
        // This tick's uniforms (staged by `prepare`) land before any mixer dispatch.
        self.belt.end(enc.encoder());
        let pixels = self.pixels;
        let px_groups = pixels.div_ceil(WORKGROUP);
        self.empty.fill(true);
        self.folded.fill(None);
        if let Some(mb) = self.meter_buf.as_ref() {
            enc.clear_buffer(mb);
        }
        // Whether the current live source exists (`EvalTrack { out: Live }` succeeded).
        let mut live_ok = false;
        let ops = std::mem::take(&mut self.ops);
        // A strip meter waiting for its composite (`(meter, candidate)`).
        let mut pending: Option<(usize, usize)> = None;
        for op in &*ops {
            if !matches!(op, GpuOp::Draw(_))
                && let Some((m, c)) = pending.take()
            {
                self.meter_alone(enc, m, c);
            }
            match op {
                GpuOp::Clear(acc) => {
                    if let Some(e) = self.empty.get_mut(acc.index()) {
                        *e = true;
                    }
                    if let Some(f) = self.folded.get_mut(acc.index()) {
                        *f = None;
                    }
                }
                GpuOp::Live { strip } => {
                    live_ok = self
                        .live
                        .get(usize::from(*strip))
                        .copied()
                        .flatten()
                        .is_some();
                }
                GpuOp::Copy {
                    strip,
                    frame,
                    instances,
                    fold,
                } => {
                    live_ok = false;
                    if let Some(e) = self.empty.get_mut(frame.index()) {
                        *e = true;
                    }
                    if let Some(f) = self.folded.get_mut(frame.index()) {
                        *f = None;
                    }
                    let cand = self.live.get(usize::from(*strip)).copied().flatten();
                    let inst = cand.and_then(|c| instances.get(c).copied().flatten());
                    let has_src = inst
                        .and_then(|i| self.sources.get(i as usize))
                        .is_some_and(Option::is_some);
                    // Folded: the readers apply the mask (the frame stays empty, so the mask
                    // op skips). Not while the strip's tap reads the masked frame, nor when
                    // the mask would not run (inactive strip).
                    let active = self.active.get(usize::from(*strip)).copied() == Some(true);
                    if *fold && self.variants_on && has_src && active && !taps.wants(*strip) {
                        if let Some(f) = self.folded.get_mut(frame.index()) {
                            *f = cand;
                        }
                        continue;
                    }
                    let (Some(src), Some(dst)) = (
                        inst.and_then(|i| self.sources.get(i as usize))
                            .and_then(Option::as_ref),
                        self.frames.get(frame.index()),
                    ) else {
                        continue;
                    };
                    enc.copy_buffer(&src.rgbw, &dst.rgbw, dst.rgbw.size());
                    enc.copy_buffer(&src.alpha, &dst.alpha, dst.alpha.size());
                    if let Some(e) = self.empty.get_mut(frame.index()) {
                        *e = false;
                    }
                }
                GpuOp::Mask {
                    strip, io, group, ..
                } => {
                    let active = self
                        .active
                        .get(usize::from(*strip))
                        .copied()
                        .unwrap_or(false);
                    if active && !self.is_empty(*io) {
                        Self::dispatch(enc, &self.mask, group, px_groups);
                    }
                }
                GpuOp::Insert(k) => {
                    let k = *k as usize;
                    let (Some(d), Some(st)) =
                        (self.insert_draws.get(k), self.insert_state.get(k).copied())
                    else {
                        continue;
                    };
                    // As on the CPU: inactive strips and empty frames skip the chain.
                    if !st.run || self.is_empty(d.io) {
                        continue;
                    }
                    if inserts.record_insert(d.instance, enc) && st.mix > 0.0 {
                        Self::dispatch(enc, &self.lerp, &d.group, px_groups);
                    }
                }
                GpuOp::Tap { strip, src } => {
                    if !taps.wants(*strip) {
                        continue;
                    }
                    let planes = self
                        .candidate(src, live_ok)
                        .and_then(|c| self.planes_of(src, c));
                    taps.record_strip(*strip, planes, pixels, enc);
                }
                GpuOp::Meter(k) => {
                    let k = *k as usize;
                    let (Some(m), Some(st)) =
                        (self.meter_draws.get(k), self.meter_state.get(k).copied())
                    else {
                        continue;
                    };
                    if !st.run {
                        continue;
                    }
                    if let Some(c) = self.candidate(&m.src, live_ok)
                        && matches!(m.groups.get(c), Some(Some(_)))
                    {
                        // Rides on the strip's composite (the next op) when that runs.
                        pending = Some((k, c));
                    }
                }
                GpuOp::Draw(k) => {
                    let k = *k as usize;
                    let (Some(d), Some(st)) = (self.draws.get(k), self.draw_state.get(k).copied())
                    else {
                        continue;
                    };
                    let meter = pending.take();
                    let cand = self.candidate(&d.src, live_ok);
                    let dispatched =
                        st.run && cand.is_some_and(|cand| self.composite_with(enc, k, cand, meter));
                    if !dispatched && let Some((m, c)) = meter {
                        self.meter_alone(enc, m, c);
                    }
                }
                GpuOp::Master { acc, group, meters } => {
                    if self.touch(enc, *acc) {
                        if let Some(m) = meters {
                            // One pass: the epilogue with the pre and post meters' first stage.
                            Self::dispatch(enc, &self.epilogue_metered, &m.fused, METER_PARTS);
                            Self::dispatch(enc, &self.meter_finish, &m.pre.1, 1);
                            Self::dispatch(enc, &self.meter_finish, &m.post.1, 1);
                        } else {
                            Self::dispatch(enc, &self.epilogue, group, px_groups);
                        }
                    }
                }
            }
        }
        if let Some((m, c)) = pending {
            self.meter_alone(enc, m, c);
        }
        self.ops = ops;
    }
}

impl GpuRecorder for MixerGpu {
    /// Records the mixer with every insert passing through ([`NoInserts`]); the engine uses
    /// [`MixerGpu::record_with`].
    fn record(&mut self, enc: &mut FrameEncoder<'_>) {
        self.record_with(enc, &mut NoInserts);
    }
}
