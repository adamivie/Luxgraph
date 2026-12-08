//! WGSL code generation (02 §7.4) from the shared [`crate::fusion::FusionPlan`].
//!
//! Pure text generation; no `wgpu` here. The GPU owner turns a [`WgslKernel`] into a pipeline
//! (`lux_render::gpu::PipelineCache`), keyed by `blake3(wgsl ‖ layout ‖ caps)` (02 §6.14).
//!
//! * [`abi`]: the binding ABI every kernel follows (group 0 uniforms, group 1 PixelTable
//!   columns, group 2 per-kernel I/O; packed rgbw storage; workgroup sizes).
//! * [`prelude`]: the WGSL twins of [`crate::ir::math`] (hash, noise, hsv). The two are pinned
//!   against each other by golden tests (`tests/wgsl_math_goldens.rs`, graph owner).
//! * [`emit_kernel`]: one fused kernel → WGSL text + source map (line ranges → node ids for
//!   `E0701`).
//! * [`CanvasEmitter`] / [`canvas`]: the M1e canvas WGSL seam. `lux_stage::CanvasTables`
//!   implements the emitter; [`canvas::emit_canvas_module`] declares the `canvas_params`
//!   uniform array and every slot's `canvas_{k}_project` / `canvas_{k}_unproject` functions,
//!   and [`canvas::emit_projection_kernel`] builds point-projection kernels from them.
//!
//! **Emission.** Codegen walks the very [`VmProgram`] the CPU VM runs (uniform section, then
//! varying section, then the five outputs), one WGSL statement per instruction over
//! function-local registers `ur{n}` / `vr{n}`. Pure ops call the prelude twin of
//! [`crate::ir::math::apply`], so both backends share one semantics.

pub mod abi;
pub mod canvas;
pub mod prelude;

use std::fmt::Write as _;

use lux_core::id::NodeId;
use thiserror::Error;

use crate::caps::GpuCaps;
use crate::fusion::{FusionGroup, FusionPlan};
use crate::ir::{Insn, Op, PixelAttr, Src, VmProgram};

/// One generated compute kernel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WgslKernel {
    /// Full WGSL module text (prelude + bindings + entry point).
    pub source: String,
    /// Entry point name (always [`abi::ENTRY_POINT`]).
    pub entry: &'static str,
    /// Bind group 2 layout of this kernel (group 0/1 are fixed by [`abi`]).
    pub io: Box<[abi::IoBinding]>,
    /// Workgroup size used for dispatch.
    pub workgroup: [u32; 3],
    /// Line ranges of the source mapped to the node they were lowered from (for `E0701`).
    pub source_map: Box<[(std::ops::Range<u32>, NodeId)]>,
}

impl WgslKernel {
    /// Pipeline-cache key input: `blake3(source ‖ layout ‖ caps fingerprint)` (02 §6.14).
    /// Hashing itself is done by the GPU owner; this returns the layout bytes.
    #[must_use]
    pub fn layout_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + self.io.len());
        out.extend_from_slice(b"lxk1");
        for w in self.workgroup {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out.extend(self.io.iter().map(|b| b.tag()));
        out
    }
}

/// Codegen failures (reported as `E0701` against the kernel's first node).
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum CodegenError {
    /// The kernel needs more storage buffers than the adapter allows and cannot be split.
    #[error("kernel needs {needed} storage buffers, adapter allows {max}")]
    TooManyBuffers {
        /// Needed.
        needed: u32,
        /// Limit.
        max: u32,
    },
    /// An IR op has no WGSL lowering (bug; the IR and the prelude are out of sync).
    #[error("IR op {0} has no WGSL lowering")]
    UnsupportedOp(&'static str),
    /// The canvas emitter rejected a projection.
    #[error("canvas projection: {0}")]
    Canvas(String),
}

/// Source of canvas projection WGSL (M1e, 03 §10.2–§10.6): implemented by
/// `lux_stage::CanvasTables` (see [`canvas`]). Slots are numbered `0..slot_count()` in
/// `Stage.canvas_order`; slot `k`'s parameters are element `k` of the `canvas_params` uniform
/// array ([`abi::CANVAS_PARAMS_BINDING`]).
pub trait CanvasEmitter: Send + Sync {
    /// Number of canvas slots (the length of `canvas_params`).
    fn slot_count(&self) -> u32;

    /// Appends slot `slot`'s WGSL functions: `canvas_{slot}_project(p: vec3<f32>) ->
    /// vec3<f32>` and, when [`Self::has_unproject`], `canvas_{slot}_unproject(uv: vec2<f32>)
    /// -> vec3<f32>`.
    ///
    /// # Errors
    /// [`CodegenError::Canvas`] if the slot does not exist.
    fn emit_slot(&self, slot: u32, out: &mut String) -> Result<(), CodegenError>;

    /// Whether slot `slot` defines `canvas_{slot}_unproject` (planar and polar projections).
    fn has_unproject(&self, slot: u32) -> bool;

    /// The `canvas_params` array as std140 bytes (`slot_count() × 112`).
    fn params_bytes(&self) -> Vec<u8>;
}

/// Inputs of one emission.
#[derive(Clone, Copy)]
pub struct EmitCx<'a> {
    /// Adapter limits (buffer count, f16).
    pub caps: &'a GpuCaps,
    /// Canvas hook (absent before M1e).
    pub canvas: Option<&'a dyn CanvasEmitter>,
}

impl std::fmt::Debug for EmitCx<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmitCx")
            .field("caps", self.caps)
            .field("canvas", &self.canvas.is_some())
            .finish()
    }
}

/// Emit WGSL for kernel `group` of `plan`. `bodies` holds the per-node VM programs (the IR the
/// VM runs is the IR codegen walks: one source of semantics).
///
/// # Errors
/// [`CodegenError`].
///
/// `bodies[i]` is the compiled (fused) program of `plan.groups[i]` (the compiler lowers each
/// group once; see [`crate::program::Step::FusedKernel`]).
pub fn emit_kernel(
    plan: &FusionPlan,
    group: &FusionGroup,
    bodies: &[VmProgram],
    cx: &EmitCx<'_>,
) -> Result<WgslKernel, CodegenError> {
    let gi = plan
        .groups
        .iter()
        .position(|g| g == group)
        .ok_or(CodegenError::UnsupportedOp("group not in plan"))?;
    let prog = bodies
        .get(gi)
        .ok_or(CodegenError::UnsupportedOp("no program for group"))?;
    let nodes: Vec<NodeId> = Vec::new();
    emit_program(prog, &nodes, cx)
}

/// Frame input ports a program reads (`FrameIn` / `FrameLoadAt`), ascending.
fn frame_ports(prog: &VmProgram) -> Vec<u32> {
    let mut v: Vec<u32> = prog
        .varying
        .iter()
        .chain(prog.uniform.iter())
        .filter(|i| matches!(i.op, Op::FrameIn | Op::FrameLoadAt))
        .map(|i| i.imm >> 8)
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// Texture ports a program samples, ascending.
fn texture_ports(prog: &VmProgram) -> Vec<u32> {
    let mut v: Vec<u32> = prog
        .varying
        .iter()
        .filter(|i| i.op == Op::SampleTex)
        .map(|i| i.imm >> 8)
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

fn src(s: Src) -> String {
    match s {
        Src::U(r) => format!("ur{r}"),
        Src::V(r) => format!("vr{r}"),
        Src::None => "0.0".to_owned(),
    }
}

fn attr_expr(a: PixelAttr) -> &'static str {
    match a {
        PixelAttr::PosX => "px_pos[i].x",
        PixelAttr::PosY => "px_pos[i].y",
        PixelAttr::PosZ => "px_pos[i].z",
        PixelAttr::PixelRand => "px_pos[i].w",
        PixelAttr::PosNormX => "lx_norm(px_pos[i].x, stage.bounds_min.x, stage.inv_extent.x)",
        PixelAttr::PosNormY => "lx_norm(px_pos[i].y, stage.bounds_min.y, stage.inv_extent.y)",
        PixelAttr::PosNormZ => "lx_norm(px_pos[i].z, stage.bounds_min.z, stage.inv_extent.z)",
        PixelAttr::PixelU => "px_u[i]",
        PixelAttr::PixelIndex => "f32(i)",
        PixelAttr::PixelCount => "f32(frame_u.n)",
        PixelAttr::PropIndex => "f32(px_topo[i].x)",
        PixelAttr::PropLocal => "f32(px_topo[i].y)",
        PixelAttr::StrandId => "f32(px_topo[i].z)",
        PixelAttr::StrandIndex => "f32(px_topo[i].w)",
        PixelAttr::PropLen => "px_lens[i].x",
        PixelAttr::PropU => "px_lens[i].y",
        PixelAttr::StrandLen => "px_lens[i].z",
        PixelAttr::StrandU => "px_lens[i].w",
    }
}

/// StageGpu buffers (group 1) an attribute reads.
fn attr_buffers(a: PixelAttr) -> &'static [abi::StageBufferKind] {
    use abi::StageBufferKind as K;
    match a {
        PixelAttr::PosX | PixelAttr::PosY | PixelAttr::PosZ | PixelAttr::PixelRand => &[K::Pos],
        PixelAttr::PosNormX | PixelAttr::PosNormY | PixelAttr::PosNormZ => &[K::Header, K::Pos],
        PixelAttr::PixelU => &[K::PixelU],
        PixelAttr::PixelIndex | PixelAttr::PixelCount => &[],
        PixelAttr::PropIndex
        | PixelAttr::PropLocal
        | PixelAttr::StrandId
        | PixelAttr::StrandIndex => &[K::Topo],
        PixelAttr::PropLen | PixelAttr::PropU | PixelAttr::StrandLen | PixelAttr::StrandU => {
            &[K::Lens]
        }
    }
}

/// The group-1 (StageGpu) buffers `prog` reads, in binding order.
fn pixel_buffers(prog: &VmProgram) -> Vec<abi::StageBufferKind> {
    let mut used: Vec<abi::StageBufferKind> = prog
        .uniform
        .iter()
        .chain(prog.varying.iter())
        .filter_map(|i| match i.op {
            Op::Attr(a) => Some(attr_buffers(a)),
            _ => None,
        })
        .flatten()
        .copied()
        .collect();
    used.sort_unstable();
    used.dedup();
    used
}

/// Declaration of one group-1 binding (the struct a binding needs is declared with it).
fn write_pixel_binding(w: &mut String, kind: abi::StageBufferKind) {
    use abi::StageBufferKind as K;
    let g1 = abi::GROUP_PIXELS;
    let b = kind.binding();
    let decl = match kind {
        K::Header => {
            w.push_str(lux_stage::gpu::WGSL_STAGE_HEADER);
            "var<uniform> stage: StageHeader"
        }
        K::Pos => "var<storage, read> px_pos: array<vec4<f32>>",
        K::Topo => "var<storage, read> px_topo: array<vec4<u32>>",
        K::Emitters => {
            w.push_str(lux_stage::gpu::WGSL_EMITTER_RANGE);
            "var<storage, read> stage_emitters: array<EmitterRange>"
        }
        K::Strands => {
            w.push_str(lux_stage::gpu::WGSL_STRAND_RANGE);
            "var<storage, read> stage_strands: array<StrandRange>"
        }
        K::StrandList => "var<storage, read> stage_strand_list: array<u32>",
        K::Lens => "var<storage, read> px_lens: array<vec4<f32>>",
        K::PixelU => "var<storage, read> px_u: array<f32>",
    };
    let _ = writeln!(w, "@group({g1}) @binding({b}) {decl};");
}

/// Declares the whole StageGpu bind group (every binding; for tests and tools that bind the
/// complete group, e.g. layout reflection). Generated kernels declare only what they read.
pub fn write_stage_bindings(w: &mut String) {
    for kind in abi::StageBufferKind::ALL {
        write_pixel_binding(w, kind);
    }
}

/// WGSL expression of one instruction (`None` for stores).
fn insn_expr(insn: &Insn, state_elems: u8) -> Result<Option<String>, CodegenError> {
    let (a, b, c) = (src(insn.a), src(insn.b), src(insn.c));
    let imm = insn.imm;
    let ch = |k: u32| ["x", "y", "z", "w"].get(k as usize).copied().unwrap_or("x");
    Ok(Some(match insn.op {
        Op::Const => format!("bitcast<f32>({imm}u)"),
        Op::Attr(at) => attr_expr(at).to_owned(),
        Op::Param => format!("params[{imm}]"),
        Op::Derived => format!("derived[{imm}]"),
        Op::CtlIn => format!("ctl[{}].{}", imm >> 8, ch(imm & 0xff)),
        Op::FrameIn | Op::FrameLoadAt => {
            let port = imm >> 8;
            let idx = if insn.op == Op::FrameLoadAt {
                format!("min(u32(max({a}, 0.0)), frame_u.n - 1u)")
            } else {
                "i".to_owned()
            };
            match imm & 0xff {
                4 => format!("in{port}_a[{idx}]"),
                k => format!("lx_unpack(in{port}_rgbw[{idx}]).{}", ch(k)),
            }
        }
        Op::Mask => format!("mask{imm}[i]"),
        Op::StLoad => format!("state[i * {state_elems}u + {imm}u]"),
        Op::StStore => return Ok(None),
        Op::SampleTex => format!(
            "textureSampleLevel(tex{}, tex{}_s, vec2<f32>({a}, {b}), {c}).{}",
            imm >> 8,
            imm >> 8,
            ch(imm & 0xff)
        ),
        Op::Neg => format!("-({a})"),
        Op::Abs => format!("abs({a})"),
        Op::Floor => format!("floor({a})"),
        Op::Ceil => format!("ceil({a})"),
        Op::Fract => format!("lx_fract({a})"),
        Op::Sin => format!("sin({a})"),
        Op::Cos => format!("cos({a})"),
        Op::Tan => format!("tan({a})"),
        Op::Exp => format!("lx_exp({a})"),
        Op::Sqrt => format!("lx_sqrt({a})"),
        Op::Tri => format!("lx_tri({a})"),
        Op::Saturate => format!("lx_saturate({a})"),
        Op::Round => format!("lx_round({a})"),
        Op::Sign => format!("lx_sign({a})"),
        Op::Log => format!("lx_log({a})"),
        Op::Add => format!("{a} + {b}"),
        Op::Sub => format!("{a} - {b}"),
        Op::Mul => format!("{a} * {b}"),
        Op::Div => format!("lx_div({a}, {b})"),
        Op::Min => format!("min({a}, {b})"),
        Op::Max => format!("max({a}, {b})"),
        Op::Pow => format!("lx_pow({a}, {b})"),
        Op::Mod => format!("lx_mod({a}, {b})"),
        Op::Step => format!("lx_step({a}, {b})"),
        Op::Lt => format!("lx_lt({a}, {b})"),
        Op::Hash => format!("lx_hash2({a}, {b})"),
        Op::Atan2 => format!("lx_atan2({a}, {b})"),
        Op::Clamp => format!("min(max({a}, {b}), {c})"),
        Op::Mix => format!("{a} + ({b} - {a}) * {c}"),
        Op::Fma => format!("fma({a}, {b}, {c})"),
        Op::Select => format!("lx_select({a}, {b}, {c})"),
        Op::Smoothstep => format!("lx_smoothstep({a}, {b}, {c})"),
        Op::Noise3 => format!("lx_noise3({a}, {b}, {c})"),
        Op::Hsv2Rgb => format!("lx_hsv2rgb({a}, {b}, {c}, {imm}u)"),
    }))
}

/// Emit WGSL for one compiled kernel program. `nodes` names the source nodes for the source
/// map (the whole body maps to the last one when given). The output frame is the last frame
/// binding of group 2.
///
/// # Errors
/// [`CodegenError::TooManyBuffers`] when the program needs more storage buffers than `cx.caps`
/// allows.
pub fn emit_program(
    prog: &VmProgram,
    nodes: &[NodeId],
    cx: &EmitCx<'_>,
) -> Result<WgslKernel, CodegenError> {
    let frames = frame_ports(prog);
    let textures = texture_ports(prog);
    let mut io: Vec<abi::IoBinding> = Vec::new();
    io.extend(frames.iter().map(|_| abi::IoBinding::FrameIn));
    io.extend(textures.iter().map(|_| abi::IoBinding::TextureIn));
    io.extend(prog.masks.iter().map(|_| abi::IoBinding::Mask));
    if prog.state_elems > 0 {
        io.push(abi::IoBinding::State);
    }
    io.push(abi::IoBinding::FrameOut);
    let pixels = pixel_buffers(prog);
    // Group 0 (params, domain_idx, derived, ctl) + the StageGpu buffers read (group 1; the
    // header is a uniform) + group 2.
    let pixel_storage = pixels.iter().filter(|k| !k.is_uniform()).count();
    let needed: u32 = 4
        + u32::try_from(pixel_storage).unwrap_or(u32::MAX)
        + io.iter()
            .map(|b| match b {
                abi::IoBinding::TextureIn | abi::IoBinding::TextureOut => 0,
                b => b.bindings(),
            })
            .sum::<u32>();
    let max = cx.caps.max_storage_buffers_per_stage;
    if needed > max {
        return Err(CodegenError::TooManyBuffers { needed, max });
    }
    let mut w = String::with_capacity(16 * 1024);
    prelude::write_source(&mut w);
    let g0 = abi::GROUP_UNIFORMS;
    let g2 = abi::GROUP_IO;
    let _ = write!(
        w,
        "const STAGE_LAYOUT_VERSION: u32 = {}u;\n\
         struct FrameU {{ t: f32, dt: f32, beat: f32, frame_idx: u32, n: u32, pad: vec3<u32> }}\n\
         @group({g0}) @binding(0) var<storage, read> params: array<f32>;\n\
         @group({g0}) @binding(1) var<uniform> frame_u: FrameU;\n\
         @group({g0}) @binding(2) var<storage, read> domain_idx: array<u32>;\n\
         @group({g0}) @binding(3) var<storage, read> derived: array<f32>;\n\
         @group({g0}) @binding(4) var<storage, read> ctl: array<vec4<f32>>;\n",
        abi::STAGE_LAYOUT_VERSION
    );
    for kind in pixels {
        write_pixel_binding(&mut w, kind);
    }
    let mut b = 0u32;
    for p in &frames {
        let _ = writeln!(
            w,
            "@group({g2}) @binding({b}) var<storage, read> in{p}_rgbw: array<vec2<u32>>;\n\
             @group({g2}) @binding({}) var<storage, read> in{p}_a: array<f32>;",
            b + 1
        );
        b += 2;
    }
    for t in &textures {
        let _ = writeln!(
            w,
            "@group({g2}) @binding({b}) var tex{t}: texture_2d<f32>;\n\
             @group({g2}) @binding({}) var tex{t}_s: sampler;",
            b + 1
        );
        b += 2;
    }
    for k in 0..prog.masks.len() {
        let _ = writeln!(
            w,
            "@group({g2}) @binding({b}) var<storage, read> mask{k}: array<f32>;"
        );
        b += 1;
    }
    if prog.state_elems > 0 {
        let _ = writeln!(
            w,
            "@group({g2}) @binding({b}) var<storage, read_write> state: array<f32>;"
        );
        b += 1;
    }
    let _ = writeln!(
        w,
        "@group({g2}) @binding({b}) var<storage, read_write> out_rgbw: array<vec2<u32>>;\n\
         @group({g2}) @binding({}) var<storage, read_write> out_a: array<f32>;",
        b + 1
    );
    let wg = abi::WORKGROUP_PIXELS.min(cx.caps.max_workgroup_size_x.max(1));
    let body_start = w.lines().count() as u32;
    let _ = writeln!(
        w,
        "@compute @workgroup_size({wg})\nfn {}(@builtin(global_invocation_id) gid: vec3<u32>) {{",
        abi::ENTRY_POINT
    );
    w.push_str("    let i = gid.x;\n    if (i >= frame_u.n) { return; }\n");
    for r in 0..prog.n_uregs {
        let _ = writeln!(w, "    var ur{r}: f32 = 0.0;");
    }
    for r in 0..prog.n_vregs {
        let _ = writeln!(w, "    var vr{r}: f32 = 0.0;");
    }
    for insn in &prog.uniform {
        if let Some(e) = insn_expr(insn, prog.state_elems)? {
            let _ = writeln!(w, "    ur{} = {e};", insn.dst);
        }
    }
    for insn in &prog.varying {
        match insn_expr(insn, prog.state_elems)? {
            Some(e) => {
                let _ = writeln!(w, "    vr{} = {e};", insn.dst);
            }
            None => {
                let _ = writeln!(
                    w,
                    "    state[i * {}u + {}u] = {};",
                    prog.state_elems,
                    insn.imm,
                    src(insn.a)
                );
            }
        }
    }
    let o = prog.outputs.map(src);
    let _ = writeln!(
        w,
        "    out_rgbw[i] = lx_pack(vec4<f32>({}, {}, {}, {}));\n    out_a[i] = {};\n}}",
        o[0], o[1], o[2], o[3], o[4]
    );
    let body_end = w.lines().count() as u32;
    Ok(WgslKernel {
        source: w,
        entry: abi::ENTRY_POINT,
        io: io.into_boxed_slice(),
        workgroup: [wg, 1, 1],
        source_map: nodes
            .last()
            .map(|n| vec![(body_start..body_end, *n)])
            .unwrap_or_default()
            .into_boxed_slice(),
    })
}

/// Parses and validates WGSL with naga (no device needed).
///
/// # Errors
/// The naga error rendered as text.
pub fn validate(source: &str) -> Result<(), String> {
    let module = naga::front::wgsl::parse_str(source).map_err(|e| e.emit_to_string(source))?;
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .map(|_| ())
    .map_err(|e| format!("{e:?}"))
}
