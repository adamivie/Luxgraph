//! Canvas sampling description: the M1e ↔ M1d seam for canvas projection in WGSL
//! (03 §10.2–§10.6).
//!
//! M1e owns *what* a canvas projection computes; M1d's codegen owns *where* it is called. For
//! every compiled canvas slot `k` this module provides:
//!
//! * [`CanvasParams`]: the uniform block (std140, 112 bytes) M1d binds per slot;
//! * [`project_cpu`] / [`unproject_cpu`]: the reference implementation (used by the CPU
//!   pixel kernels, the precomputed per-pixel uv buffer and the tests);
//! * [`CanvasSamplingDesc::wgsl`]: WGSL text defining `canvas_{k}_project(p: vec3<f32>) ->
//!   vec3<f32>` (`xy` = uv in canvas space, `z` = 1 if valid, 0 if not, e.g. behind a
//!   perspective eye) and, when the projection is invertible on its surface,
//!   `canvas_{k}_unproject(uv: vec2<f32>) -> vec3<f32>`.
//!
//! The WGSL reads only `canvas_params[k]` (declared by M1d as
//! `var<uniform> canvas_params: array<CanvasParams, N>`) so the text is self-contained apart
//! from that declaration and the `CanvasParams` struct, which [`WGSL_PRELUDE`] defines. Pixel
//! kernels normally do not call `project` at all: they read the uv buffer (`px_uv[k]`)
//! precomputed with [`project_cpu`] at compile time; the function exists for effects that
//! project arbitrary points (e.g. 3D particles onto a canvas). M1d's naga validation test
//! compiles [`WGSL_PRELUDE`] + every kind's text; this crate does not depend on naga.
//!
//! Projection math (`L = m · (p, 1)`, local coordinates):
//!
//! | kind | raw `(s, t)` | `a` | `b` |
//! |---|---|---|---|
//! | Planar | `(L.x, L.y)` | – | – |
//! | Perspective | `(L.x · f / −L.z, L.y · f / −L.z)`, valid iff `L.z < 0` | `f = 1/tan(fov/2)` | – |
//! | Cylindrical | `(fract(atan2(L.z, L.x) / τ), L.y)` | – | – |
//! | Spherical (equirect) | `(fract(atan2(L.z, L.x) / τ), acos(L.y / ‖L‖) / π)` | – | – |
//! | Polar | `(fract(atan2(L.y, L.x) / τ), ‖L.xy‖)` | – | – |
//!
//! then `uv = (raw − bounds.xy) · bounds.zw`.

use std::f32::consts::{FRAC_1_PI, TAU};
use std::fmt::Write as _;

use thiserror::Error;

use lux_model::doc::canvas::{
    CanvasProjection, EdgeMode, FootprintMode, ProjFilter, SphereMapping, ViewBasis,
};

/// `1/τ` as an f32. Angles are turned into turns by **multiplying** with this constant on both
/// backends (never by dividing by τ): a WGSL quotient is only bounded to 2.5 ULP, and here it
/// would feed the `fract` wrap (M1d precision contract: no quotient feeds a discontinuity). The
/// WGSL embeds the constants by their bit patterns, so both sides use the same value.
pub const INV_TAU: f32 = 0.159_154_94;
/// `1/π` as an f32 (see [`INV_TAU`]).
pub const INV_PI: f32 = FRAC_1_PI;

/// WGSL definition of the per-slot uniform block (M1d declares the array binding).
pub const WGSL_PRELUDE: &str = "struct CanvasParams {\n  m: mat4x4<f32>,\n  a: vec4<f32>,\n  b: vec4<f32>,\n  bounds: vec4<f32>,\n}\n";

/// Projection kind code stored in `CanvasParams.b.w` (informational; the WGSL is specialised
/// per slot, so shaders never branch on it).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum ProjKind {
    /// Orthographic planar.
    Planar = 0,
    /// Perspective.
    Perspective = 1,
    /// Cylindrical.
    Cylindrical = 2,
    /// Spherical, equirectangular.
    SphericalEquirect = 3,
    /// Polar.
    Polar = 4,
    /// Per-pixel uv from data (no projection function; uv buffer only).
    Custom = 5,
}

/// Errors building a sampling description.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum CanvasWgslError {
    /// A basis or axis vector is zero or not finite.
    #[error("degenerate projection basis")]
    DegenerateBasis,
    /// Not supported in M1 (octahedral sphere mapping).
    #[error("projection not supported in M1: {0}")]
    Unsupported(&'static str),
}

/// Uniform block of one canvas slot (std140, 112 bytes; see [`WGSL_PRELUDE`]).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct CanvasParams {
    /// World → local affine transform, column-major (`m[c][r]`).
    pub m: [[f32; 4]; 4],
    /// Kind-specific parameters (see the module table).
    pub a: [f32; 4],
    /// Reserved; `b.w` = [`ProjKind`] as f32.
    pub b: [f32; 4],
    /// `(min_s, min_t, 1/(max_s − min_s), 1/(max_t − min_t))`.
    pub bounds: [f32; 4],
}

impl CanvasParams {
    /// Byte size.
    pub const SIZE: usize = 112;

    /// Packs to std140 little-endian bytes.
    #[must_use]
    pub fn pack(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::SIZE);
        for col in &self.m {
            for x in col {
                out.extend_from_slice(&x.to_le_bytes());
            }
        }
        for v in [&self.a, &self.b, &self.bounds] {
            for x in v {
                out.extend_from_slice(&x.to_le_bytes());
            }
        }
        out
    }

    /// Kind.
    #[must_use]
    pub fn kind(&self) -> ProjKind {
        // Stored as an exact small integer.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        match self.b[3] as u32 {
            0 => ProjKind::Planar,
            1 => ProjKind::Perspective,
            2 => ProjKind::Cylindrical,
            3 => ProjKind::SphericalEquirect,
            4 => ProjKind::Polar,
            _ => ProjKind::Custom,
        }
    }

    /// Builds the parameters of `proj` with raw-space bounds `[min, max]` (from
    /// `CanvasBounds`; `Fit` bounds are computed by the canvas compiler with [`raw_cpu`]).
    ///
    /// # Errors
    /// [`CanvasWgslError`] for degenerate bases or projections outside M1.
    pub fn new(
        proj: &CanvasProjection,
        min: [f32; 2],
        max: [f32; 2],
    ) -> Result<Self, CanvasWgslError> {
        let (m, a, kind) = match proj {
            CanvasProjection::Planar { basis } => {
                (basis_matrix(basis)?, [0.0; 4], ProjKind::Planar)
            }
            CanvasProjection::Polar { basis } => (basis_matrix(basis)?, [0.0; 4], ProjKind::Polar),
            CanvasProjection::Perspective {
                eye,
                target,
                up,
                fov_deg,
            } => {
                let fwd = norm(sub(*target, *eye))?;
                let right = norm(cross(fwd, *up))?;
                let up = cross(right, fwd);
                // Camera looks down −z.
                let basis = [right, up, [-fwd[0], -fwd[1], -fwd[2]]];
                let half = (fov_deg.to_radians() * 0.5).tan();
                if !(half.is_finite() && half > 0.0) {
                    return Err(CanvasWgslError::DegenerateBasis);
                }
                (
                    rows_to_matrix(basis, *eye),
                    [1.0 / half, 0.0, 0.0, 0.0],
                    ProjKind::Perspective,
                )
            }
            CanvasProjection::Cylindrical { origin, axis, zero } => {
                let y = norm(*axis)?;
                let x = norm(*zero)?;
                let z = cross(x, y);
                (
                    rows_to_matrix([x, y, z], *origin),
                    [0.0; 4],
                    ProjKind::Cylindrical,
                )
            }
            CanvasProjection::Spherical { center, mapping } => match mapping {
                SphereMapping::Equirect => (
                    rows_to_matrix([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], *center),
                    [0.0; 4],
                    ProjKind::SphericalEquirect,
                ),
                SphereMapping::Octahedral => {
                    return Err(CanvasWgslError::Unsupported("octahedral sphere mapping"));
                }
            },
            CanvasProjection::Custom { .. } => (identity(), [0.0; 4], ProjKind::Custom),
        };
        let ds = max[0] - min[0];
        let dt = max[1] - min[1];
        let inv = |d: f32| if d.abs() > f32::EPSILON { 1.0 / d } else { 1.0 };
        #[allow(clippy::cast_precision_loss)]
        let b = [0.0, 0.0, 0.0, kind as u32 as f32];
        Ok(Self {
            m,
            a,
            b,
            bounds: [min[0], min[1], inv(ds), inv(dt)],
        })
    }
}

/// Raw projection `(s, t, valid)` of world point `p` (before bounds normalisation).
#[must_use]
pub fn raw_cpu(params: &CanvasParams, p: [f32; 3]) -> [f32; 3] {
    let l = apply(&params.m, p);
    match params.kind() {
        ProjKind::Planar | ProjKind::Custom => [l[0], l[1], 1.0],
        ProjKind::Perspective => {
            if l[2] < 0.0 {
                let f = params.a[0];
                [l[0] * f / -l[2], l[1] * f / -l[2], 1.0]
            } else {
                [0.0, 0.0, 0.0]
            }
        }
        ProjKind::Cylindrical => [fract(l[2].atan2(l[0]) * INV_TAU), l[1], 1.0],
        ProjKind::SphericalEquirect => {
            let r = (l[0] * l[0] + l[1] * l[1] + l[2] * l[2]).sqrt();
            let t = if r > 0.0 {
                (l[1] / r).clamp(-1.0, 1.0).acos() * INV_PI
            } else {
                0.0
            };
            [fract(l[2].atan2(l[0]) * INV_TAU), t, 1.0]
        }
        ProjKind::Polar => [
            fract(l[1].atan2(l[0]) * INV_TAU),
            (l[0] * l[0] + l[1] * l[1]).sqrt(),
            1.0,
        ],
    }
}

/// Projects world point `p` to canvas uv; `z` = 1 if valid. Mirrors the WGSL exactly.
#[must_use]
pub fn project_cpu(params: &CanvasParams, p: [f32; 3]) -> [f32; 3] {
    let [s, t, ok] = raw_cpu(params, p);
    [
        (s - params.bounds[0]) * params.bounds[2],
        (t - params.bounds[1]) * params.bounds[3],
        ok,
    ]
}

/// Inverse of [`project_cpu`] on the projection surface (planar: the plane; polar: the
/// plane). `None` for kinds without a surface inverse in M1.
#[must_use]
pub fn unproject_cpu(params: &CanvasParams, uv: [f32; 2]) -> Option<[f32; 3]> {
    let s = uv[0] / params.bounds[2] + params.bounds[0];
    let t = uv[1] / params.bounds[3] + params.bounds[1];
    let local = match params.kind() {
        ProjKind::Planar => [s, t, 0.0],
        ProjKind::Polar => {
            let (sin, cos) = turn_angle(s).sin_cos();
            [t * cos, t * sin, 0.0]
        }
        _ => return None,
    };
    Some(apply_inverse_rigid(&params.m, local))
}

/// Everything M1d needs to sample canvas slot `slot`.
#[derive(Clone, Debug, PartialEq)]
pub struct CanvasSamplingDesc {
    /// Texture-array slot (= position in `Stage.canvas_order`).
    pub slot: u32,
    /// Uniform block.
    pub params: CanvasParams,
    /// Texture size.
    pub size: [u32; 2],
    /// Filter.
    pub filter: ProjFilter,
    /// Footprint of area filtering.
    pub footprint: FootprintMode,
    /// Edge handling (`u` of cylindrical/spherical/polar always repeats).
    pub edge: EdgeMode,
    /// WGSL functions for this slot.
    pub wgsl: String,
}

impl CanvasSamplingDesc {
    /// Builds the description and its WGSL.
    #[must_use]
    pub fn new(
        slot: u32,
        params: CanvasParams,
        size: [u32; 2],
        filter: ProjFilter,
        footprint: FootprintMode,
        edge: EdgeMode,
    ) -> Self {
        let wgsl = wgsl_for(slot, params.kind());
        Self {
            slot,
            params,
            size,
            filter,
            footprint,
            edge,
            wgsl,
        }
    }
}

/// WGSL text of slot `k` (see the module docs for the contract).
#[must_use]
pub fn wgsl_for(k: u32, kind: ProjKind) -> String {
    let mut s = String::new();
    let inv_tau = format!("bitcast<f32>({}u)", INV_TAU.to_bits());
    let inv_pi = format!("bitcast<f32>({}u)", INV_PI.to_bits());
    let tau = format!("bitcast<f32>({}u)", TAU.to_bits());
    let raw = match kind {
        ProjKind::Planar | ProjKind::Custom => "vec3<f32>(l.x, l.y, 1.0)".to_owned(),
        ProjKind::Perspective => {
            "select(vec3<f32>(0.0), vec3<f32>(l.x * c.a.x / -l.z, l.y * c.a.x / -l.z, 1.0), l.z < 0.0)"
                .to_owned()
        }
        ProjKind::Cylindrical => format!("vec3<f32>(fract(atan2(l.z, l.x) * {inv_tau}), l.y, 1.0)"),
        ProjKind::SphericalEquirect => format!(
            "vec3<f32>(fract(atan2(l.z, l.x) * {inv_tau}), select(0.0, acos(clamp(l.y / length(l), -1.0, 1.0)) * {inv_pi}, length(l) > 0.0), 1.0)"
        ),
        ProjKind::Polar => {
            format!("vec3<f32>(fract(atan2(l.y, l.x) * {inv_tau}), length(l.xy), 1.0)")
        }
    };
    let _ = write!(
        s,
        "fn canvas_{k}_project(p: vec3<f32>) -> vec3<f32> {{\n  let c = canvas_params[{k}u];\n  let l = (c.m * vec4<f32>(p, 1.0)).xyz;\n  let r = {raw};\n  return vec3<f32>((r.xy - c.bounds.xy) * c.bounds.zw, r.z);\n}}\n"
    );
    let local = match kind {
        ProjKind::Planar => Some("vec3<f32>(st, 0.0)".to_owned()),
        // The angle is range-reduced to [−π, π] (`turn_angle`): WGSL bounds sin/cos only there.
        ProjKind::Polar => Some(format!(
            "vec3<f32>(st.y * cos((st.x - floor(st.x + 0.5)) * {tau}), st.y * sin((st.x - floor(st.x + 0.5)) * {tau}), 0.0)"
        )),
        _ => None,
    };
    if let Some(local) = local {
        // Rigid inverse: R^T (l − t), with R the upper 3×3 of m and t its translation column.
        let _ = write!(
            s,
            "fn canvas_{k}_unproject(uv: vec2<f32>) -> vec3<f32> {{\n  let c = canvas_params[{k}u];\n  let st = uv / c.bounds.zw + c.bounds.xy;\n  let l = {local} - c.m[3].xyz;\n  let r = mat3x3<f32>(c.m[0].xyz, c.m[1].xyz, c.m[2].xyz);\n  return transpose(r) * l;\n}}\n"
        );
    }
    s
}

/// The angle of `s` turns, range-reduced to `[−π, π]` (`(s − ⌊s + ½⌋) · τ`; the subtraction is
/// exact). WGSL bounds `sin`/`cos` only on `[−π, π]` (absolute error ≤ 2⁻¹¹), so the polar
/// inverse reduces before it calls them, on both backends.
#[must_use]
pub fn turn_angle(s: f32) -> f32 {
    (s - (s + 0.5).floor()) * TAU
}

// ---- small vector helpers --------------------------------------------------------------------

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn norm(a: [f32; 3]) -> Result<[f32; 3], CanvasWgslError> {
    let l = dot(a, a).sqrt();
    if l.is_finite() && l > 1e-9 {
        Ok([a[0] / l, a[1] / l, a[2] / l])
    } else {
        Err(CanvasWgslError::DegenerateBasis)
    }
}
fn fract(x: f32) -> f32 {
    x - x.floor()
}
fn identity() -> [[f32; 4]; 4] {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

/// Orthonormalised planar basis → matrix (rows u, v, n = u × v; origin at `basis.origin`).
fn basis_matrix(b: &ViewBasis) -> Result<[[f32; 4]; 4], CanvasWgslError> {
    let u = norm(b.u)?;
    let n = norm(cross(u, b.v))?;
    let v = cross(n, u);
    Ok(rows_to_matrix([u, v, n], b.origin))
}

/// Column-major matrix whose rows are `rows` and which maps `origin` to 0.
fn rows_to_matrix(rows: [[f32; 3]; 3], origin: [f32; 3]) -> [[f32; 4]; 4] {
    let mut m = identity();
    for (r, row) in rows.iter().enumerate() {
        for c in 0..3 {
            m[c][r] = row[c];
        }
        m[3][r] = -dot(*row, origin);
    }
    m
}

fn apply(m: &[[f32; 4]; 4], p: [f32; 3]) -> [f32; 3] {
    let mut out = [0.0; 3];
    for (r, o) in out.iter_mut().enumerate() {
        *o = m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r];
    }
    out
}

fn apply_inverse_rigid(m: &[[f32; 4]; 4], l: [f32; 3]) -> [f32; 3] {
    let d = [l[0] - m[3][0], l[1] - m[3][1], l[2] - m[3][2]];
    // Rᵀ d: column c of m holds row-entries R[r][c] = m[c][r]; (Rᵀ d)_c = Σ_r R[r][c] d_r.
    let mut out = [0.0; 3];
    for (c, o) in out.iter_mut().enumerate() {
        *o = m[c][0] * d[0] + m[c][1] * d[1] + m[c][2] * d[2];
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use proptest::prelude::*;

    use super::*;

    fn front() -> CanvasProjection {
        CanvasProjection::default()
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn planar_front_maps_bounds_to_unit_square() {
        let c = CanvasParams::new(&front(), [-1.0, 0.0], [1.0, 2.0]).unwrap();
        let uv = project_cpu(&c, [0.0, 1.0, 5.0]);
        assert!(close(uv[0], 0.5) && close(uv[1], 0.5) && close(uv[2], 1.0));
        let uv = project_cpu(&c, [1.0, 2.0, -3.0]);
        assert!(close(uv[0], 1.0) && close(uv[1], 1.0));
        assert_eq!(c.pack().len(), CanvasParams::SIZE);
    }

    #[test]
    fn perspective_rejects_points_behind_the_eye() {
        let p = CanvasProjection::Perspective {
            eye: [0.0, 0.0, 10.0],
            target: [0.0; 3],
            up: [0.0, 1.0, 0.0],
            fov_deg: 90.0,
        };
        let c = CanvasParams::new(&p, [-1.0, -1.0], [1.0, 1.0]).unwrap();
        assert!(close(project_cpu(&c, [0.0, 0.0, 0.0])[0], 0.5));
        assert!(close(project_cpu(&c, [0.0, 0.0, 20.0])[2], 0.0));
        // fov 90 → f = 1: a point at x = depth projects to the right edge.
        assert!(close(project_cpu(&c, [5.0, 0.0, 5.0])[0], 1.0));
    }

    #[test]
    fn cylindrical_and_polar_wrap_u() {
        let cyl = CanvasProjection::Cylindrical {
            origin: [0.0; 3],
            axis: [0.0, 1.0, 0.0],
            zero: [1.0, 0.0, 0.0],
        };
        let c = CanvasParams::new(&cyl, [0.0, 0.0], [1.0, 1.0]).unwrap();
        assert!(close(project_cpu(&c, [1.0, 0.5, 0.0])[0], 0.0));
        assert!(close(project_cpu(&c, [-1.0, 0.5, 0.0])[0], 0.5));
        assert!(close(project_cpu(&c, [1.0, 0.5, 0.0])[1], 0.5));
    }

    #[test]
    fn degenerate_and_unsupported_are_errors() {
        let bad = CanvasProjection::Planar {
            basis: ViewBasis {
                origin: [0.0; 3],
                u: [1.0, 0.0, 0.0],
                v: [2.0, 0.0, 0.0],
            },
        };
        assert_eq!(
            CanvasParams::new(&bad, [0.0; 2], [1.0; 2]),
            Err(CanvasWgslError::DegenerateBasis)
        );
        let oct = CanvasProjection::Spherical {
            center: [0.0; 3],
            mapping: SphereMapping::Octahedral,
        };
        assert!(matches!(
            CanvasParams::new(&oct, [0.0; 2], [1.0; 2]),
            Err(CanvasWgslError::Unsupported(_))
        ));
    }

    #[test]
    fn wgsl_names_and_unproject_presence() {
        let w = wgsl_for(3, ProjKind::Planar);
        assert!(w.contains("fn canvas_3_project(p: vec3<f32>) -> vec3<f32>"));
        assert!(w.contains("fn canvas_3_unproject(uv: vec2<f32>) -> vec3<f32>"));
        assert!(w.contains("canvas_params[3u]"));
        let w = wgsl_for(0, ProjKind::SphericalEquirect);
        assert!(w.contains("fn canvas_0_project") && !w.contains("unproject"));
    }

    proptest! {
        /// `unproject(project(p)) == p` for points on a rotated, offset plane.
        #[test]
        fn planar_round_trip(ox in -5.0f32..5.0, oy in -5.0f32..5.0, ang in 0.0f32..6.0,
                             s in -3.0f32..3.0, t in -3.0f32..3.0) {
            let u = [ang.cos(), 0.0, ang.sin()];
            let v = [0.0, 1.0, 0.0];
            let basis = ViewBasis { origin: [ox, oy, 0.0], u, v };
            let c = CanvasParams::new(&CanvasProjection::Planar { basis }, [-4.0, -4.0], [4.0, 4.0]).unwrap();
            let p = [ox + s * u[0], oy + t, s * u[2]];
            let uv = project_cpu(&c, p);
            let q = unproject_cpu(&c, [uv[0], uv[1]]).unwrap();
            for i in 0..3 { prop_assert!((p[i] - q[i]).abs() < 1e-3, "{p:?} vs {q:?}"); }
        }
    }
}
