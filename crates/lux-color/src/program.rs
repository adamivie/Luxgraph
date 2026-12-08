//! Compiled colour program (04 §5.2, M0 subset). Built on the compile thread, `Arc`-shared in the
//! output plan; kernels only read it.
//!
//! M0 supports (errata "Unified M0 scope", 04 §19 M0): `Calibration::Native` with a D65 (or
//! native) white point, `GamutMode::{Preserve, Clip}`, identity look curve, explicit-W merge
//! and greedy W extraction (`ExtractMode::{Off, Accurate}`, uncalibrated W = (1,1,1)),
//! `EncodeCurve::{Linear, ReceiverGamma}`, 8-bit wire depth, no dithering and default safety
//! caps. M1e adds `Calibration::Gains` (diagonal white balance, stage 3) and
//! `LookCurve::Gamma` (stage 2). Anything else is reported as
//! [`ColorCompileError::Unsupported`]; the plan compiler then falls back to the default
//! profile and emits a diagnostic.

use lux_ic::{BitDepth, ChannelLayout, Emitter, IcSpec};
use lux_model::doc::output::{
    Calibration, ColorProfile, DitherSel, EncodeCurve, ExtractMode, GamutMode, LookCurve,
    SafetyCaps, WhitePointSel,
};

/// Identity 3×3 matrix.
pub const IDENTITY: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// Uncalibrated W emitter vector in device RGB at duty 1 (04 §5.5: W = (1,1,1)).
pub const UNCALIBRATED_W: [f32; 3] = [1.0, 1.0, 1.0];

/// Emitter extraction plan (stage 5).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ExtractPlan {
    /// RGB device: explicit W is merged into RGB as `W · white_rgb`.
    Rgb {
        /// Calibrated white in device RGB.
        white_rgb: [f32; 3],
    },
    /// RGBW device, greedy extraction: explicit W to the W emitter first (excess spills to
    /// RGB), then `w += amount · min_i(rgb_i / w_vec_i)` subtracted from RGB.
    Greedy {
        /// W emitter colour in device RGB units at duty 1.
        w_vec: [f32; 3],
        /// Extraction amount 0..1 (0 = `ExtractMode::Off`: W only from explicit requests).
        amount: f32,
    },
}

/// Receiver encode (stage 10).
#[derive(Clone, Debug, PartialEq)]
pub enum EncodeRt {
    /// Duty is sent as is.
    Identity,
    /// `code = duty^(1/γ)`.
    Pow {
        /// `1/γ`.
        inv_g: f32,
    },
}

/// Compiled colour program for one (profile × IC layout) pair.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorProgram {
    /// Stage 2 look curve exponent (`c^g` per channel; `None` = identity).
    pub look_gamma: Option<f32>,
    /// Stage 3 matrix (identity for Native, diagonal for Gains).
    pub m: [[f32; 3]; 3],
    /// Stage 4.
    pub gamut: GamutMode,
    /// Stage 5.
    pub extract: ExtractPlan,
    /// Stage 10.
    pub encode: EncodeRt,
    /// Wire depth (M0: 8-bit).
    pub depth: BitDepth,
    /// Wire layout (emitter order, bytes per pixel).
    pub layout: ChannelLayout,
}

impl ColorProgram {
    /// The default program for `layout` (04 §3 `ColorProfileRef::Default`: Native, Preserve,
    /// Accurate extraction, Linear encode).
    ///
    /// # Errors
    /// [`ColorCompileError`] if the layout itself is not supported in M0.
    pub fn default_for(layout: &ChannelLayout) -> Result<Self, ColorCompileError> {
        build(&ColorProfile::default(), layout)
    }
}

/// Compile error (diagnostic material for the plan compiler).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ColorCompileError {
    /// The profile uses a feature not available in this milestone.
    #[error("colour profile feature not supported yet: {0}")]
    Unsupported(&'static str),
    /// A profile value is out of range.
    #[error("invalid colour profile value: {0}")]
    Invalid(&'static str),
}

/// Compiles a profile for a port's IC and channel layout.
///
/// `layout` is the port's resolved wire layout (IC emitters in the port's colour order); `ic`
/// is used to check that the layout belongs to it.
///
/// # Errors
/// [`ColorCompileError`] for unsupported profile features (plan compile reports and falls back
/// to the default profile) or invalid values.
pub fn compile_color_program(
    profile: &ColorProfile,
    ic: &IcSpec,
    layout: &ChannelLayout,
) -> Result<ColorProgram, ColorCompileError> {
    let colour_slots = layout
        .emitters
        .iter()
        .filter(|e| !matches!(e, Emitter::Fixed(_)))
        .count();
    if colour_slots != ic.channels() {
        return Err(ColorCompileError::Invalid(
            "layout channel count does not match the IC",
        ));
    }
    build(profile, layout)
}

fn build(
    profile: &ColorProfile,
    layout: &ChannelLayout,
) -> Result<ColorProgram, ColorCompileError> {
    use ColorCompileError::{Invalid, Unsupported};

    // Layout: R, G, B, optional single W and constant bytes; 8-bit only.
    if layout.depth != BitDepth::B8 {
        return Err(Unsupported("16-bit output (M3)"));
    }
    let mut has_w = false;
    for e in &layout.emitters {
        match e {
            Emitter::R | Emitter::G | Emitter::B | Emitter::Fixed(_) => {}
            Emitter::W => has_w = true,
            Emitter::Ww | Emitter::Cw => return Err(Unsupported("dual-white emitters (M3)")),
            Emitter::A | Emitter::Uv | Emitter::Lime => {
                return Err(Unsupported("amber/UV/lime emitters (M3)"));
            }
        }
    }

    // Stage 3: calibration and white point.
    let m = match profile.calibration {
        Calibration::Native => IDENTITY,
        Calibration::Gains { r, g, b } => {
            if ![r, g, b].iter().all(|x| x.is_finite() && *x >= 0.0) {
                return Err(Invalid("calibration gains must be finite and non-negative"));
            }
            [[r, 0.0, 0.0], [0.0, g, 0.0], [0.0, 0.0, b]]
        }
        _ => return Err(Unsupported("calibration other than Native / Gains (M3)")),
    };
    match profile.white_point {
        WhitePointSel::D65 | WhitePointSel::Native => {}
        WhitePointSel::Cct(_) | WhitePointSel::Xy(..) => {
            return Err(Unsupported("white point targets (M3)"));
        }
    }

    // Stage 2: look curve.
    let look_gamma = match profile.look {
        LookCurve::Identity => None,
        LookCurve::Gamma(g) => {
            if !(g.is_finite() && g > 0.0) {
                return Err(Invalid("look gamma must be a positive number"));
            }
            ((g - 1.0).abs() >= f32::EPSILON).then_some(g)
        }
    };

    // Stage 4: gamut.
    let gamut = match profile.gamut {
        GamutMode::Preserve => GamutMode::Preserve,
        GamutMode::Clip => GamutMode::Clip,
        GamutMode::Knee { .. } => return Err(Unsupported("knee gamut mapping (M1)")),
    };

    // Stage 5: W merge / extraction.
    let amount = profile.extraction.amount;
    if !(amount.is_finite() && (0.0..=1.0).contains(&amount)) {
        return Err(Invalid("extraction amount must be in 0..=1"));
    }
    let white_rgb = mat_mul(&m, [1.0, 1.0, 1.0]);
    let extract = if has_w {
        let amount = match profile.extraction.mode {
            ExtractMode::Off => 0.0,
            ExtractMode::Accurate => amount,
            ExtractMode::Boost => return Err(Unsupported("Boost extraction (M1)")),
        };
        ExtractPlan::Greedy {
            w_vec: UNCALIBRATED_W,
            amount,
        }
    } else {
        ExtractPlan::Rgb { white_rgb }
    };

    // Stage 10: encode curve.
    let encode = match &profile.encode {
        EncodeCurve::Linear => EncodeRt::Identity,
        EncodeCurve::ReceiverGamma(g) => {
            if !(g.is_finite() && *g > 0.0) {
                return Err(Invalid("receiver gamma must be a positive number"));
            }
            if (*g - 1.0).abs() < f32::EPSILON {
                EncodeRt::Identity
            } else {
                EncodeRt::Pow { inv_g: 1.0 / *g }
            }
        }
        EncodeCurve::Lut(_) => return Err(Unsupported("encode LUTs (M2)")),
    };

    // Stages 7 and 11 are not in M0: accept only settings that make them no-ops.
    if matches!(profile.dither, DitherSel::On { .. }) {
        return Err(Unsupported("temporal dithering (M1)"));
    }
    if profile.caps != SafetyCaps::default() {
        return Err(Unsupported("safety caps (M3)"));
    }
    match profile.bit_depth {
        lux_model::doc::output::BitDepthSel::B16 => {
            return Err(Unsupported("16-bit output (M3)"));
        }
        lux_model::doc::output::BitDepthSel::Auto | lux_model::doc::output::BitDepthSel::B8 => {}
    }

    Ok(ColorProgram {
        look_gamma,
        m,
        gamut,
        extract,
        encode,
        depth: layout.depth,
        layout: layout.clone(),
    })
}

/// `m · v`.
#[inline]
#[must_use]
pub fn mat_mul(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

#[cfg(test)]
mod tests {
    use lux_ic::{ColorOrder, IcDb};
    use lux_model::doc::output::ExtractionSettings;

    use super::*;

    fn ic(id: &str) -> IcSpec {
        IcDb::builtin().unwrap().get(id).unwrap().clone()
    }

    #[test]
    fn default_programs() {
        let rgb = ic("ws2812b");
        let l = rgb.layout(None, None).unwrap();
        let p = compile_color_program(&ColorProfile::default(), &rgb, &l).unwrap();
        assert_eq!(p.m, IDENTITY);
        assert_eq!(p.gamut, GamutMode::Preserve);
        assert_eq!(
            p.extract,
            ExtractPlan::Rgb {
                white_rgb: [1.0; 3]
            }
        );
        assert_eq!(p.encode, EncodeRt::Identity);

        let rgbw = ic("sk6812_rgbw");
        let l = rgbw.layout(None, None).unwrap();
        let p = compile_color_program(&ColorProfile::default(), &rgbw, &l).unwrap();
        assert_eq!(
            p.extract,
            ExtractPlan::Greedy {
                w_vec: [1.0; 3],
                amount: 1.0
            }
        );
        assert_eq!(ColorProgram::default_for(&l).unwrap(), p);
    }

    #[test]
    fn options_and_rejections() {
        let rgbw = ic("sk6812_rgbw");
        let l = rgbw.layout(None, None).unwrap();
        let mut prof = ColorProfile {
            encode: EncodeCurve::ReceiverGamma(2.0),
            extraction: ExtractionSettings {
                mode: ExtractMode::Off,
                ..ExtractionSettings::default()
            },
            ..ColorProfile::default()
        };
        let p = compile_color_program(&prof, &rgbw, &l).unwrap();
        assert_eq!(p.encode, EncodeRt::Pow { inv_g: 0.5 });
        assert!(matches!(p.extract, ExtractPlan::Greedy { amount, .. } if amount == 0.0));

        prof.encode = EncodeCurve::ReceiverGamma(-1.0);
        assert!(matches!(
            compile_color_program(&prof, &rgbw, &l),
            Err(ColorCompileError::Invalid(_))
        ));
        prof.encode = EncodeCurve::Linear;
        prof.look = LookCurve::Gamma(2.2);
        assert_eq!(
            compile_color_program(&prof, &rgbw, &l).unwrap().look_gamma,
            Some(2.2)
        );
        prof.look = LookCurve::Gamma(1.0);
        assert_eq!(
            compile_color_program(&prof, &rgbw, &l).unwrap().look_gamma,
            None
        );
        prof.look = LookCurve::Gamma(0.0);
        assert!(matches!(
            compile_color_program(&prof, &rgbw, &l),
            Err(ColorCompileError::Invalid(_))
        ));
        prof.look = LookCurve::Identity;
        prof.calibration = Calibration::Gains {
            r: 1.0,
            g: 0.9,
            b: 0.8,
        };
        assert_eq!(
            compile_color_program(&prof, &rgbw, &l).unwrap().m,
            [[1.0, 0.0, 0.0], [0.0, 0.9, 0.0], [0.0, 0.0, 0.8]]
        );
        prof.calibration = Calibration::Gains {
            r: -1.0,
            g: 0.9,
            b: f32::NAN,
        };
        assert!(matches!(
            compile_color_program(&prof, &rgbw, &l),
            Err(ColorCompileError::Invalid(_))
        ));
        prof.calibration = Calibration::Native;

        // Layout from another IC.
        let rgb_layout = ic("ws2811").layout(Some(&ColorOrder::Rgb), None).unwrap();
        assert!(matches!(
            compile_color_program(&ColorProfile::default(), &rgbw, &rgb_layout),
            Err(ColorCompileError::Invalid(_))
        ));
        let l16 = rgbw.layout(None, Some(BitDepth::B16)).unwrap();
        assert!(compile_color_program(&ColorProfile::default(), &rgbw, &l16).is_err());
    }
}
