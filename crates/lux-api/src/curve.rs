//! `ParamMeta.curve` (01 §5.2): the mapping between a parameter's native range and the
//! normalized 0..1 domain used by faders, `SetLiveNormalized` and OSC `/norm` addresses, plus
//! the golden vectors exported to `apps/studio/src/gen/curves.ts` (07 R7) so the Studio's
//! `to_norm` / `from_norm` match the engine bit-for-bit within `1e-6`.
//!
//! Formulas (`n` in 0..=1, `[min, max]` the native range):
//!
//! | Curve | `from_norm(n)` | `to_norm(v)` |
//! |---|---|---|
//! | `linear` | `min + n·(max−min)` | `(v−min)/(max−min)` |
//! | `log` (requires `0 < min < max`) | `min·(max/min)^n` | `ln(v/min)/ln(max/min)` |
//! | `exp{k}` (`k ≠ 0`) | `min + (max−min)·(e^{k·n}−1)/(e^k−1)` | `ln(1 + (e^k−1)·t)/k`, `t = (v−min)/(max−min)` |
//! | `steps{n: s}` (`s ≥ 2`) | `min + round(n·(s−1))/(s−1)·(max−min)` | `round(t·(s−1))/(s−1)` |
//!
//! Inputs are clamped to the domain; degenerate ranges (`min == max`) map everything to `min`
//! / `0`. `log` with a non-positive `min` and `exp` with `|k| < 1e-6` fall back to `linear`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A parameter's normalization curve.
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Curve {
    /// Linear.
    #[default]
    Linear,
    /// Exponential with steepness `k` (positive: fine control near `min`).
    Exp {
        /// Steepness.
        k: f64,
    },
    /// Logarithmic (frequencies, times).
    Log,
    /// `n` discrete steps.
    Steps {
        /// Number of steps (≥ 2).
        n: u32,
    },
}

const EPS: f64 = 1e-6;

fn unit(t: f64) -> f64 {
    if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) }
}

impl Curve {
    /// Native value of normalized `n`.
    #[must_use]
    pub fn from_norm(self, n: f64, min: f64, max: f64) -> f64 {
        let n = unit(n);
        if (max - min).abs() < f64::EPSILON {
            return min;
        }
        match self {
            Self::Log if min > 0.0 && max > 0.0 => min * (max / min).powf(n),
            Self::Exp { k } if k.abs() >= EPS => {
                min + (max - min) * (k * n).exp_m1() / k.exp_m1()
            }
            Self::Steps { n: s } if s >= 2 => {
                let s = f64::from(s - 1);
                min + (n * s).round() / s * (max - min)
            }
            _ => min + n * (max - min),
        }
    }

    /// Normalized value of native `v`.
    #[must_use]
    pub fn to_norm(self, v: f64, min: f64, max: f64) -> f64 {
        if (max - min).abs() < f64::EPSILON {
            return 0.0;
        }
        let t = unit((v - min) / (max - min));
        match self {
            Self::Log if min > 0.0 && max > 0.0 => {
                let v = v.clamp(min.min(max), min.max(max));
                unit((v / min).ln() / (max / min).ln())
            }
            Self::Exp { k } if k.abs() >= EPS => unit((k.exp_m1() * t).ln_1p() / k),
            Self::Steps { n: s } if s >= 2 => {
                let s = f64::from(s - 1);
                (t * s).round() / s
            }
            _ => t,
        }
    }
}

/// One golden vector: `from_norm(n) == v` and `to_norm(v) == n_back`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct CurveVector {
    /// Curve.
    pub curve: Curve,
    /// Range minimum.
    pub min: f64,
    /// Range maximum.
    pub max: f64,
    /// Normalized input.
    pub n: f64,
    /// `from_norm(n)`.
    pub v: f64,
    /// `to_norm(v)`.
    pub n_back: f64,
}

/// The golden vectors exported to `curves.ts`.
#[must_use]
pub fn golden_vectors() -> Vec<CurveVector> {
    let cases: [(Curve, f64, f64); 8] = [
        (Curve::Linear, 0.0, 1.0),
        (Curve::Linear, -12.0, 12.0),
        (Curve::Log, 20.0, 20_000.0),
        (Curve::Log, 0.001, 10.0),
        (Curve::Exp { k: 3.0 }, 0.0, 1.0),
        (Curve::Exp { k: -2.0 }, 0.0, 100.0),
        (Curve::Steps { n: 5 }, 0.0, 4.0),
        (Curve::Steps { n: 3 }, 1.0, 2.0),
    ];
    let ns = [0.0, 0.1, 0.25, 0.5, 0.75, 0.9, 1.0];
    let mut out = Vec::with_capacity(cases.len() * ns.len());
    for (curve, min, max) in cases {
        for n in ns {
            let v = curve.from_norm(n, min, max);
            out.push(CurveVector {
                curve,
                min,
                max,
                n,
                v,
                n_back: curve.to_norm(v, min, max),
            });
        }
    }
    out
}

/// `curves.ts`: the `Curve` type and the golden vectors.
///
/// # Errors
/// Serialization / export failures.
pub fn typescript() -> Result<String, String> {
    let types = specta::Types::default()
        .register::<Curve>()
        .register::<CurveVector>();
    let decls = specta_typescript::Typescript::default()
        .header(crate::schema::TS_HEADER)
        .export(&types, specta_serde::Format)
        .map_err(|e| e.to_string())?;
    let vectors = serde_json::to_string_pretty(&golden_vectors()).map_err(|e| e.to_string())?;
    Ok(format!(
        "{decls}\n/** Golden vectors: `from_norm(n) == v`, `to_norm(v) == n_back` (tolerance 1e-6, 01 §5.2). */\nexport const CURVE_VECTORS: readonly CurveVector[] = {vectors};\n"
    ))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn known_points() {
        assert!((Curve::Log.from_norm(0.5, 20.0, 20_000.0) - 632.455_532).abs() < 1e-3);
        assert_eq!(Curve::Linear.from_norm(0.25, -12.0, 12.0), -6.0);
        assert_eq!(Curve::Steps { n: 5 }.from_norm(0.3, 0.0, 4.0), 1.0);
        assert_eq!(Curve::Exp { k: 3.0 }.from_norm(1.0, 0.0, 1.0), 1.0);
        assert_eq!(Curve::Linear.from_norm(2.0, 0.0, 1.0), 1.0);
        assert_eq!(Curve::Linear.to_norm(5.0, 5.0, 5.0), 0.0);
        assert_eq!(Curve::Log.from_norm(0.5, -1.0, 1.0), 0.0); // log falls back to linear
    }

    #[test]
    fn vectors_round_trip() {
        for g in golden_vectors() {
            if !matches!(g.curve, Curve::Steps { .. }) {
                assert!((g.n_back - g.n).abs() < 1e-9, "{g:?}");
            }
        }
    }

    proptest! {
        #[test]
        fn monotonic_and_inverse(n in 0.0f64..=1.0, k in -6.0f64..6.0) {
            for (c, min, max) in [
                (Curve::Linear, -5.0, 5.0),
                (Curve::Log, 0.01, 1000.0),
                (Curve::Exp { k }, 0.0, 10.0),
            ] {
                let v = c.from_norm(n, min, max);
                prop_assert!((min..=max).contains(&v));
                prop_assert!((c.to_norm(v, min, max) - n).abs() < 1e-6);
                prop_assert!(c.from_norm((n + 0.01).min(1.0), min, max) >= v - 1e-9);
            }
        }
    }
}
