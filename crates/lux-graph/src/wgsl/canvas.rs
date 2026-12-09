//! Canvas projection WGSL in codegen (03 §10.2–§10.6; the M1e ↔ M1d seam of
//! `M1e-interfaces.md` §7 and `M1d-interfaces.md` §6).
//!
//! M1e owns *what* a canvas projection computes (`lux_stage::canvas_wgsl`: the CPU reference,
//! the `CanvasParams` uniform block and one WGSL text per slot); codegen owns *where* it goes:
//!
//! * [`emit_canvas_module`] writes the `CanvasParams` struct, the uniform array
//!   `@group(0) @binding(5) var<uniform> canvas_params: array<CanvasParams, N>` and every slot's
//!   functions, in slot order. Any kernel that needs a canvas function appends this module.
//! * [`emit_projection_kernel`] is the generic point-projection kernel (03 §10: effects that
//!   project arbitrary points, e.g. particles, onto a canvas): it maps `array<vec4<f32>>` points
//!   through `canvas_{k}_project` or `canvas_{k}_unproject`. It goes through the regular
//!   pipeline path (naga reflection, [`super::abi`]), which is how the GPU parity tests run the
//!   M1e WGSL on a device.
//!
//! Pixel kernels never call `project` per frame: they read the uv the stage compiler
//! precomputed with `project_cpu` (`CanvasSlotData.uv`).
//!
//! `lux_stage::CanvasTables` implements [`CanvasEmitter`] here (this crate depends on
//! `lux-stage`; `lux-stage` has no naga or codegen dependency).

use std::fmt::Write as _;

use lux_stage::canvas::CanvasTables;
use lux_stage::canvas_wgsl::{CanvasParams, ProjKind, WGSL_PRELUDE, wgsl_for};

use super::{CanvasEmitter, CodegenError, EmitCx, WgslKernel, abi};

/// Largest number of canvas slots one module can declare: the WebGPU minimum of
/// `max_uniform_buffer_binding_size` (64 KiB) divided by the 112-byte `CanvasParams`.
pub const MAX_CANVAS_SLOTS: u32 = 65_536 / CanvasParams::SIZE as u32;

/// Workgroup size of [`emit_projection_kernel`].
pub const PROJECTION_WORKGROUP: u32 = 64;

impl CanvasEmitter for CanvasTables {
    fn slot_count(&self) -> u32 {
        u32::try_from(self.slots.len()).unwrap_or(u32::MAX)
    }

    fn emit_slot(&self, slot: u32, out: &mut String) -> Result<(), CodegenError> {
        let data = self
            .slots
            .get(slot as usize)
            .ok_or_else(|| CodegenError::Canvas(format!("canvas slot {slot} does not exist")))?;
        if data.sampling.slot != slot {
            return Err(CodegenError::Canvas(format!(
                "canvas slot {slot} holds the description of slot {}",
                data.sampling.slot
            )));
        }
        out.push_str(&data.sampling.wgsl);
        Ok(())
    }

    fn has_unproject(&self, slot: u32) -> bool {
        self.slots
            .get(slot as usize)
            .is_some_and(|d| matches!(d.sampling.params.kind(), ProjKind::Planar | ProjKind::Polar))
    }

    fn params_bytes(&self) -> Vec<u8> {
        self.slots
            .iter()
            .flat_map(|d| d.sampling.params.pack())
            .collect()
    }
}

/// A canvas module built from explicit slot descriptions (tools and tests that have
/// `CanvasParams` but no compiled stage).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CanvasSlots {
    /// Parameters of slots `0..len`.
    pub params: Vec<CanvasParams>,
}

impl CanvasEmitter for CanvasSlots {
    fn slot_count(&self) -> u32 {
        u32::try_from(self.params.len()).unwrap_or(u32::MAX)
    }

    fn emit_slot(&self, slot: u32, out: &mut String) -> Result<(), CodegenError> {
        let p = self
            .params
            .get(slot as usize)
            .ok_or_else(|| CodegenError::Canvas(format!("canvas slot {slot} does not exist")))?;
        out.push_str(&wgsl_for(slot, p.kind()));
        Ok(())
    }

    fn has_unproject(&self, slot: u32) -> bool {
        self.params
            .get(slot as usize)
            .is_some_and(|p| matches!(p.kind(), ProjKind::Planar | ProjKind::Polar))
    }

    fn params_bytes(&self) -> Vec<u8> {
        self.params.iter().flat_map(CanvasParams::pack).collect()
    }
}

/// Appends the canvas module of `canvas` to `out`: the `CanvasParams` struct, the
/// `canvas_params` uniform array (group 0, [`abi::CANVAS_PARAMS_BINDING`]) and every slot's
/// functions.
///
/// # Errors
/// [`CodegenError::Canvas`] when there is no slot, more than [`MAX_CANVAS_SLOTS`], or a slot
/// cannot be emitted.
pub fn emit_canvas_module(
    canvas: &dyn CanvasEmitter,
    out: &mut String,
) -> Result<(), CodegenError> {
    let n = canvas.slot_count();
    if n == 0 {
        return Err(CodegenError::Canvas("the stage has no canvas".to_owned()));
    }
    if n > MAX_CANVAS_SLOTS {
        return Err(CodegenError::Canvas(format!(
            "{n} canvases exceed the {MAX_CANVAS_SLOTS} one uniform binding can hold"
        )));
    }
    out.push_str(WGSL_PRELUDE);
    let _ = writeln!(
        out,
        "@group({}) @binding({}) var<uniform> canvas_params: array<CanvasParams, {n}>;",
        abi::GROUP_UNIFORMS,
        abi::CANVAS_PARAMS_BINDING
    );
    for k in 0..n {
        canvas.emit_slot(k, out)?;
    }
    Ok(())
}

/// Direction of a projection kernel.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ProjectionDir {
    /// `out[i] = (canvas_k_project(in[i].xyz), 0)`: uv in `xy`, validity in `z`.
    Project,
    /// `out[i] = (canvas_k_unproject(in[i].xy), 1)`: world point in `xyz`.
    Unproject,
}

/// A compute kernel mapping points through canvas slot `slot` (see the module docs).
///
/// Bindings: group 0 binding [`abi::CANVAS_PARAMS_BINDING`] (`canvas_params`), group 2
/// `[FieldIn, FieldOut]` = `pts: array<vec4<f32>>` (read) and `outv: array<vec4<f32>>`
/// (written; its length is the invocation count).
///
/// # Errors
/// [`CodegenError::Canvas`] without a canvas emitter in `cx`, for a missing slot, or for an
/// unproject of a projection without a surface inverse.
pub fn emit_projection_kernel(
    cx: &EmitCx<'_>,
    slot: u32,
    dir: ProjectionDir,
) -> Result<WgslKernel, CodegenError> {
    let canvas = cx
        .canvas
        .ok_or_else(|| CodegenError::Canvas("no canvas emitter".to_owned()))?;
    if slot >= canvas.slot_count() {
        return Err(CodegenError::Canvas(format!(
            "canvas slot {slot} does not exist"
        )));
    }
    if dir == ProjectionDir::Unproject && !canvas.has_unproject(slot) {
        return Err(CodegenError::Canvas(format!(
            "canvas slot {slot} has no inverse projection"
        )));
    }
    let mut w = String::with_capacity(4096);
    emit_canvas_module(canvas, &mut w)?;
    let g2 = abi::GROUP_IO;
    let wg = PROJECTION_WORKGROUP.min(cx.caps.max_workgroup_size_x.max(1));
    let body = match dir {
        ProjectionDir::Project => format!("vec4<f32>(canvas_{slot}_project(pts[i].xyz), 0.0)"),
        ProjectionDir::Unproject => {
            format!("vec4<f32>(canvas_{slot}_unproject(pts[i].xy), 1.0)")
        }
    };
    let _ = write!(
        w,
        "@group({g2}) @binding(0) var<storage, read> pts: array<vec4<f32>>;\n\
         @group({g2}) @binding(1) var<storage, read_write> outv: array<vec4<f32>>;\n\
         @compute @workgroup_size({wg})\n\
         fn {}(@builtin(global_invocation_id) gid: vec3<u32>) {{\n    \
             let i = gid.x;\n    \
             if (i >= arrayLength(&outv) || i >= arrayLength(&pts)) {{ return; }}\n    \
             outv[i] = {body};\n\
         }}\n",
        abi::ENTRY_POINT
    );
    Ok(WgslKernel {
        source: w,
        entry: abi::ENTRY_POINT,
        io: vec![abi::IoBinding::FieldIn, abi::IoBinding::FieldOut].into_boxed_slice(),
        workgroup: [wg, 1, 1],
        source_map: Box::default(),
        io_ports: vec![u16::MAX; 2].into_boxed_slice(),
        sanitizes_output: false,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use lux_model::doc::canvas::{CanvasProjection, SphereMapping, ViewBasis};

    use super::*;
    use crate::caps::GpuCaps;
    use crate::wgsl::validate;

    fn projections() -> Vec<CanvasProjection> {
        vec![
            CanvasProjection::default(),
            CanvasProjection::Perspective {
                eye: [0.0, 1.0, 10.0],
                target: [0.0; 3],
                up: [0.0, 1.0, 0.0],
                fov_deg: 60.0,
            },
            CanvasProjection::Cylindrical {
                origin: [0.0; 3],
                axis: [0.0, 1.0, 0.0],
                zero: [1.0, 0.0, 0.0],
            },
            CanvasProjection::Spherical {
                center: [0.0, 1.0, 0.0],
                mapping: SphereMapping::Equirect,
            },
            CanvasProjection::Polar {
                basis: ViewBasis {
                    origin: [0.0; 3],
                    u: [1.0, 0.0, 0.0],
                    v: [0.0, 0.0, 1.0],
                },
            },
        ]
    }

    fn slots() -> CanvasSlots {
        CanvasSlots {
            params: projections()
                .iter()
                .map(|p| CanvasParams::new(p, [-1.0, -1.0], [1.0, 1.0]).unwrap())
                .collect(),
        }
    }

    #[test]
    fn module_with_every_projection_kind_validates_with_naga() {
        let s = slots();
        let mut w = String::new();
        emit_canvas_module(&s, &mut w).unwrap();
        // A caller of every function, so naga checks each signature and body.
        w.push_str("@compute @workgroup_size(1) fn main() {\n    var acc = vec3<f32>(0.0);\n");
        for k in 0..s.slot_count() {
            let _ = writeln!(
                w,
                "    acc += canvas_{k}_project(vec3<f32>(0.5, 0.25, -2.0));"
            );
            if s.has_unproject(k) {
                let _ = writeln!(w, "    acc += canvas_{k}_unproject(vec2<f32>(0.5, 0.5));");
            }
        }
        w.push_str("    _ = acc;\n}\n");
        validate(&w).unwrap_or_else(|e| panic!("{e}\n{w}"));
        assert!(w.contains("var<uniform> canvas_params: array<CanvasParams, 5>"));
        assert_eq!(s.params_bytes().len(), 5 * CanvasParams::SIZE);
    }

    #[test]
    fn projection_kernels_validate_and_reject_misuse() {
        let s = slots();
        let caps = GpuCaps {
            max_storage_buffers_per_stage: 8,
            max_storage_buffer_binding_size: 1 << 27,
            max_workgroup_size_x: 256,
            max_workgroups_per_dimension: 65535,
            max_texture_dimension_2d: 8192,
            storage_rgba16f: false,
            shader_f16: false,
            software: true,
        };
        let cx = EmitCx {
            domain: crate::wgsl::EmitDomain::Pixels,
            caps: &caps,
            canvas: Some(&s),
            sanitize_out: false,
        };
        for k in 0..s.slot_count() {
            let p = emit_projection_kernel(&cx, k, ProjectionDir::Project).unwrap();
            validate(&p.source).unwrap_or_else(|e| panic!("{e}\n{}", p.source));
            let u = emit_projection_kernel(&cx, k, ProjectionDir::Unproject);
            if s.has_unproject(k) {
                validate(&u.unwrap().source).unwrap();
            } else {
                assert!(matches!(u, Err(CodegenError::Canvas(_))));
            }
        }
        assert!(emit_projection_kernel(&cx, 9, ProjectionDir::Project).is_err());
        let none = EmitCx {
            domain: crate::wgsl::EmitDomain::Pixels,
            caps: &caps,
            canvas: None,
            sanitize_out: false,
        };
        assert!(emit_projection_kernel(&none, 0, ProjectionDir::Project).is_err());
        let empty = CanvasSlots::default();
        assert!(emit_canvas_module(&empty, &mut String::new()).is_err());
    }
}
