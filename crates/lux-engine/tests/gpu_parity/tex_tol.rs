//! `tex_tol`: per-element parity bounds of the GPU texture path (M1c-B1 §4.4; the texture rows
//! of the M1d-VERIFICATION **Precision contract**). Shared by the device tests of lux-render
//! (`tests/gpu_texture.rs`, through `#[path]`) and the engine parity suite (`gpu_parity`).
//!
//! Every bound is derived from what WGSL guarantees for the operations the texture kernels
//! execute, propagated element by element; none is fitted to observations:
//!
//! | stage | bound |
//! |---|---|
//! | level-0 store | `tol0 = e_field + ulp16(v)`: f32 → f16 may round to either neighbour |
//! | mip level k (2×2 box) | `tol_k = max tap tol_{k−1} + ulp16(M) + 3·ulp32(M)`, M = max \|tap\| |
//! | bilinear sample | `max tap tol + (\|Δx\| + \|Δy\|)·ulp32(max(\|x\|, \|y\|)) + 3·ulp32(M)` |
//! | trilinear | `max(tol_a, tol_b) + ulp32(M)` (`t = l − floor(l)` is exact) |
//! | f16 output store | `+ ulp16(out)` |
//!
//! * Box: three f32 adds (one ulp32 of the running sum each, bounded by 4·M · 2^-24 ≤ ulp32(M)
//!   per add after the exact `× 0.25`); the CPU twin sums the same f32 values in the same order.
//! * Bilinear: the weights come from `fx = x − floor(x)` with `x = u·w − 0.5`, which either side
//!   may contract into an FMA; that moves `fx` by at most one ulp32 of `x`, and the result by
//!   `|Δ|·δfx` where Δ is the tap difference along the axis. Each of the three lerps
//!   (`a + (b − a)·f`) may contract on one side only: one ulp32 of the max tap each. A lerp is a
//!   convex combination, so tap errors pass through without growing.
//! * Non-finite UV components read as 0 and non-finite LODs as level 0 on both sides (exact).
#![allow(dead_code, unreachable_pub)]

/// One f32 ULP at magnitude `v` (2^-149 below the normal range).
#[must_use]
pub fn ulp32(v: f32) -> f32 {
    let a = v.abs();
    if !a.is_finite() {
        return f32::INFINITY;
    }
    if a < f32::MIN_POSITIVE {
        return f32::from_bits(1);
    }
    let e = i32::try_from((a.to_bits() >> 23) & 0xff).unwrap_or(0) - 127;
    2f32.powi(e - 23)
}

/// One f16 ULP at magnitude `v` (2^-24 below the f16 normal range; saturates at the top
/// binade).
#[must_use]
pub fn ulp16(v: f32) -> f32 {
    let a = v.abs();
    if a < 1.0 / 16_384.0 {
        return 1.0 / 16_777_216.0;
    }
    let e = i32::try_from((a.to_bits() >> 23) & 0xff).unwrap_or(0) - 127;
    2f32.powi(e.min(15) - 10)
}

/// One stage of the texture path, with what its bound depends on.
#[derive(Copy, Clone, Debug)]
pub enum TexStage {
    /// Level-0 texel store of value `v` whose f32 field evaluation is within `e_field`.
    Store {
        /// Bound of the f32 field evaluation (0 for an exact input).
        e_field: f32,
        /// Stored value (CPU).
        v: f32,
    },
    /// Mip texel from its 2×2 window: the window's taps (CPU values of level k−1) and their
    /// bounds.
    Mip {
        /// Taps.
        taps: [f32; 4],
        /// Bounds of the taps.
        tols: [f32; 4],
    },
    /// Bilinear sample: taps `[t00, t10, t01, t11]` (CPU values), their bounds and the sample
    /// coordinates `x = u·w − 0.5`, `y = v·h − 0.5`.
    Sample {
        /// Taps `[t00, t10, t01, t11]`.
        taps: [f32; 4],
        /// Bounds of the taps.
        tols: [f32; 4],
        /// Texel-space x.
        x: f32,
        /// Texel-space y.
        y: f32,
    },
    /// Trilinear mix of two level samples `a`, `b` (CPU values) with bounds `ta`, `tb`.
    Trilinear {
        /// Sample of the lower level.
        a: f32,
        /// Its bound.
        ta: f32,
        /// Sample of the upper level.
        b: f32,
        /// Its bound.
        tb: f32,
    },
    /// Store of `v` (bound `tol` so far) into an f16 frame or texture.
    Output {
        /// Value (CPU).
        v: f32,
        /// Bound before the store.
        tol: f32,
    },
}

fn max4(v: [f32; 4]) -> f32 {
    v.iter().fold(0.0f32, |m, x| m.max(*x))
}

/// The bound `|gpu − cpu|` of one element after `stage` (see the module table).
#[must_use]
pub fn tex_tol(stage: TexStage) -> f32 {
    match stage {
        TexStage::Store { e_field, v } => e_field + ulp16(v.abs() + e_field),
        TexStage::Mip { taps, tols } => {
            let t = max4(tols);
            let m = max4(taps.map(f32::abs)) + t;
            t + ulp16(m) + 3.0 * ulp32(4.0 * m)
        }
        TexStage::Sample { taps, tols, x, y } => {
            let t = max4(tols);
            let m = max4(taps.map(f32::abs)) + t;
            let [t00, t10, t01, t11] = taps;
            let dx = (t10 - t00).abs().max((t11 - t01).abs()) + 2.0 * t;
            let dy = (t01 - t00).abs().max((t11 - t10).abs()) + 2.0 * t;
            let dfx = ulp32(x.abs().max(0.5));
            let dfy = ulp32(y.abs().max(0.5));
            t + dx * dfx + dy * dfy + 3.0 * ulp32(2.0 * m)
        }
        TexStage::Trilinear { a, ta, b, tb } => {
            let t = ta.max(tb);
            t + ulp32(2.0 * (a.abs().max(b.abs()) + t))
        }
        TexStage::Output { v, tol } => tol + ulp16(v.abs() + tol),
    }
}
