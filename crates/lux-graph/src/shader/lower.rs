//! Lowering of Field / Pixel shaders into kernel IR, the Image clock and the Image pass
//! module (M1c-B1 §3).
//!
//! A Field or Pixel shader node is an ordinary kernel node ([`ShaderKernelNode`]): its
//! `lower` emits the `LuxCtx` fields the shader reads (existing pixel attributes, compile-time
//! per-pixel tables for `grid` / `grid_size` / `prop_rand`, derived uniforms for the clock),
//! the own-pixel values of its frame inputs, a `CallArg` chain, one `ShaderCall` and four
//! `ShaderOut`s. It fuses like any varying subgraph (opaque Pixel shaders excepted: their
//! frame inputs are flagged as neighbour reads, rule M5).
//!
//! The clock (`time = clip_t mod 3600`, `beat = clip_beat mod 1024`, `dt`) is computed in f64
//! by `prepare` and rounded once to f32 (02 §10.2, "derived values come from prepare").

use std::sync::Arc;

use lux_core::Diagnostic;

use super::emit::{self, EmitBindings};
use super::template::{CtxField, Flavour, ShaderTemplate};
use crate::context::EvalCtx;
use crate::ir::{IrBuilder, PixelAttr, Val};
use crate::node::{KernelNode, NodeError};
use crate::params::ParamRefs;
use crate::state::NodeState;

/// Derived slots of a shader node: `time`, `beat`, `dt`.
pub const CLOCK_SLOTS: u32 = 3;

/// Writes the shader clock into `derived[0..3]`.
pub fn write_clock(cx: &EvalCtx<'_>, derived: &mut [f32]) {
    let t = &cx.fx.time;
    let vals = [
        t.clip_t.rem_euclid(3600.0) as f32,
        t.clip_beat.rem_euclid(1024.0) as f32,
        t.dt,
    ];
    for (d, v) in derived.iter_mut().zip(vals) {
        *d = if v.is_finite() { v } else { 0.0 };
    }
}

/// The clock node of an Image shader (its only per-frame work; the pass itself is GPU).
#[derive(Debug, Default)]
pub struct ShaderClock;

impl KernelNode for ShaderClock {
    fn derived_len(&self) -> u32 {
        CLOCK_SLOTS
    }

    fn lower(&self, _b: &mut IrBuilder, _params: &ParamRefs) -> Result<(), Diagnostic> {
        Err(Diagnostic::error(
            "E0501",
            "Image shader passes have no kernel lowering",
        ))
    }

    fn prepare(
        &mut self,
        cx: &EvalCtx<'_>,
        derived: &mut [f32],
        _state: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError> {
        write_clock(cx, derived);
        Ok(())
    }
}

/// Compile-time per-pixel tables for ctx fields with no pixel attribute.
#[derive(Clone, Debug, Default)]
pub struct CtxTables {
    /// `grid.x`, `grid.y` (native buffer cell of the pixel in its emitter).
    pub grid: Option<[Arc<[f32]>; 2]>,
    /// `grid_size` (native buffer size of the pixel's emitter).
    pub grid_size: Option<[Arc<[f32]>; 2]>,
    /// `prop_rand = lux_hash11(prop_index ^ 0x9E3779B9)`.
    pub prop_rand: Option<Arc<[f32]>>,
}

impl CtxTables {
    /// The tables `template` needs, from the compiled stage's pixel table.
    #[must_use]
    pub fn build(template: &ShaderTemplate, table: &lux_stage::PixelTable) -> Self {
        let n = table.len as usize;
        let m = template.ctx_mask;
        let mut out = Self::default();
        if m.has(CtxField::Grid) {
            let mut x = vec![0.0f32; n];
            let mut y = vec![0.0f32; n];
            for (i, xy) in table.native_xy.iter().enumerate().take(n) {
                x[i] = xy[0] as f32;
                y[i] = xy[1] as f32;
            }
            out.grid = Some([x.into(), y.into()]);
        }
        if m.has(CtxField::GridSize) {
            let mut w = vec![0.0f32; n];
            let mut h = vec![0.0f32; n];
            for (i, id) in table.identity.iter().enumerate().take(n) {
                if let Some(e) = table.emitters.get(id.emitter as usize) {
                    w[i] = e.native_w as f32;
                    h[i] = e.native_h as f32;
                }
            }
            out.grid_size = Some([w.into(), h.into()]);
        }
        if m.has(CtxField::PropRand) {
            let mut r = vec![0.0f32; n];
            for (i, t) in table.topo.iter().enumerate().take(n) {
                r[i] = super::prelude_ref::hash11(t[0] ^ 0x9E37_79B9);
            }
            out.prop_rand = Some(r.into());
        }
        out
    }
}

/// A Field or Pixel shader node (M1c-B1 §3.2).
#[derive(Clone, Debug)]
pub struct ShaderKernelNode {
    /// Template.
    pub template: Arc<ShaderTemplate>,
    /// Node input ports of the template's frame inputs (Pixel).
    pub frame_ports: Vec<usize>,
    /// Node input ports of the template's texture inputs.
    pub texture_ports: Vec<usize>,
    /// Key of the first user param (`None`: no params).
    pub first_param: Option<smol_str::SmolStr>,
    /// Per-pixel ctx tables.
    pub tables: CtxTables,
}

fn table_mask(b: &mut IrBuilder, t: &Arc<[f32]>) -> Val {
    let key = Arc::as_ptr(t).cast::<f32>() as usize;
    b.mask_keyed(key, || t.to_vec().into_boxed_slice())
}

impl KernelNode for ShaderKernelNode {
    fn derived_len(&self) -> u32 {
        CLOCK_SLOTS
    }

    fn lower(&self, b: &mut IrBuilder, params: &ParamRefs) -> Result<(), Diagnostic> {
        let t = &self.template;
        let mut args: Vec<Val> = Vec::with_capacity(t.arg_count() as usize);
        let missing = || {
            Diagnostic::error(
                "E0701",
                "internal: shader ctx table missing (rebuild the node)",
            )
        };
        for f in t.ctx_mask.fields() {
            match f {
                CtxField::Pos => {
                    for a in [PixelAttr::PosX, PixelAttr::PosY, PixelAttr::PosZ] {
                        args.push(b.attr(a));
                    }
                }
                CtxField::PosNorm => {
                    for a in [
                        PixelAttr::PosNormX,
                        PixelAttr::PosNormY,
                        PixelAttr::PosNormZ,
                    ] {
                        args.push(b.attr(a));
                    }
                }
                CtxField::Normal => {
                    let z = b.konst(0.0);
                    args.extend([z, z, z]);
                }
                CtxField::Uv => {
                    args.push(b.attr(PixelAttr::PosNormX));
                    args.push(b.attr(PixelAttr::PosNormY));
                }
                CtxField::StrandU => args.push(b.attr(PixelAttr::StrandU)),
                CtxField::StrandIndex => args.push(b.attr(PixelAttr::StrandIndex)),
                CtxField::StrandLen => args.push(b.attr(PixelAttr::StrandLen)),
                CtxField::Grid => {
                    let [x, y] = self.tables.grid.as_ref().ok_or_else(missing)?;
                    args.push(table_mask(b, x));
                    args.push(table_mask(b, y));
                }
                CtxField::GridSize => {
                    let [w, h] = self.tables.grid_size.as_ref().ok_or_else(missing)?;
                    args.push(table_mask(b, w));
                    args.push(table_mask(b, h));
                }
                CtxField::PropIndex => args.push(b.attr(PixelAttr::PropIndex)),
                CtxField::PropRand => {
                    let r = self.tables.prop_rand.as_ref().ok_or_else(missing)?;
                    args.push(table_mask(b, r));
                }
                CtxField::PixelRand => args.push(b.attr(PixelAttr::PixelRand)),
                CtxField::Time => args.push(b.derived(0)),
                CtxField::Beat => args.push(b.derived(1)),
                CtxField::Dt => args.push(b.derived(2)),
            }
        }
        if t.flavour == Flavour::Pixel {
            for &port in &self.frame_ports {
                let v = b.input_rgbwa(port);
                args.extend_from_slice(&v[..4]);
            }
        }
        let local = self
            .first_param
            .as_deref()
            .and_then(|k| params.offset(k))
            .unwrap_or(0);
        let call = b.shader_call(
            Arc::clone(t),
            local,
            &self.texture_ports,
            &self.frame_ports,
            &args,
        );
        let one = b.konst(1.0);
        if t.flavour == Flavour::Field && t.scalar_out {
            let v = b.shader_out(call, 0);
            let z = b.konst(0.0);
            b.output([v, z, z, z, one]);
        } else {
            let o = [0, 1, 2, 3].map(|k| b.shader_out(call, k));
            b.output([o[0], o[1], o[2], o[3], one]);
        }
        Ok(())
    }

    fn prepare(
        &mut self,
        cx: &EvalCtx<'_>,
        derived: &mut [f32],
        _state: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError> {
        write_clock(cx, derived);
        Ok(())
    }
}

/// The fragment-only module of an Image shader instance for `raster::ImagePass`: the
/// template at slot 0 with its textures in group 1 (`2k` / `2k + 1`), the param block as
/// `lux_pv`, the clock from `lux_dv`, and the entry point `lux_image_main`.
///
/// `param_base` / `derived_base` are absolute offsets into the instance's param block and
/// derived values; `params_vec4` / `derived_vec4` the array lengths the pass binds.
///
/// # Errors
/// A message for an internal emission failure.
pub fn image_module(
    t: &ShaderTemplate,
    param_base: u32,
    params_vec4: u32,
    derived_base: u32,
    derived_vec4: u32,
) -> Result<String, String> {
    if t.flavour != Flavour::Image {
        return Err("not an Image shader".into());
    }
    let p = emit::prefix(t, 0);
    let mut s = emit::emit_template(t, 0, EmitBindings { group: 1, first: 0 })?;
    let n = t.param_len.max(1);
    let pv = |o: u32| format!("lux_pv[{}][{}]", o / 4, o % 4);
    let dv = |o: u32| format!("lux_dv[{}][{}]", o / 4, o % 4);
    if t.param_len > 0 {
        if param_base + t.param_len > params_vec4 * 4 {
            return Err("param block shorter than the shader's params".into());
        }
        s.push_str(&format!(
            "@group(0) @binding(0) var<uniform> lux_pv: array<vec4<f32>, {params_vec4}>;\n"
        ));
    }
    if derived_base + CLOCK_SLOTS > derived_vec4 * 4 {
        return Err("derived block shorter than the shader clock".into());
    }
    s.push_str(&format!(
        "@group(0) @binding(2) var<uniform> lux_dv: array<vec4<f32>, {derived_vec4}>;\n\
         struct LuxImage {{ size: vec2<f32>, inv_size: vec2<f32> }}\n\
         @group(0) @binding(3) var<uniform> lux_image: LuxImage;\n"
    ));
    let params: Vec<String> = (0..n)
        .map(|k| {
            if k < t.param_len {
                pv(param_base + k)
            } else {
                "0.0".into()
            }
        })
        .collect();
    s.push_str(&format!(
        "@fragment fn lux_image_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {{\n    \
         let fr = {p}LuxFrame({}, {}, {}, lux_image.size);\n    \
         return {p}lux_call(pos.xy * lux_image.inv_size, pos.xy, array<f32, {n}>({}), fr);\n}}\n",
        dv(derived_base),
        dv(derived_base + 1),
        dv(derived_base + 2),
        params.join(", ")
    ));
    Ok(s)
}

/// Entry point of [`image_module`].
pub const IMAGE_ENTRY: &str = "lux_image_main";
