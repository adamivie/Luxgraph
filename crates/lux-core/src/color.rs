//! Linear-light colour value used at control rate (02 §3.1 `Color`).

use serde::{Deserialize, Serialize};

/// Linear-light, scene-referred RGBW colour with alpha.
///
/// * R, G, B are linear Rec.709 primaries; values above 1 are allowed (HDR headroom up to
///   `FRAME_MAX`, 02 §3.8).
/// * W is an *explicit additive white request* relative to the output's calibrated white
///   (02 §22.4); generators leave it at 0 unless asked.
/// * A is straight (not premultiplied) coverage in `[0, 1]` for control values; Frames store
///   premultiplied colour.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LinColor {
    /// Linear red.
    pub r: f32,
    /// Linear green.
    pub g: f32,
    /// Linear blue.
    pub b: f32,
    /// Explicit white request.
    #[serde(default)]
    pub w: f32,
    /// Alpha (straight).
    #[serde(default = "one")]
    pub a: f32,
}

fn one() -> f32 {
    1.0
}

impl LinColor {
    /// Opaque black.
    pub const BLACK: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        w: 0.0,
        a: 1.0,
    };
    /// Opaque RGB white (W = 0).
    pub const WHITE: Self = Self {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        w: 0.0,
        a: 1.0,
    };
    /// Fully transparent black.
    pub const TRANSPARENT: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        w: 0.0,
        a: 0.0,
    };

    /// Opaque RGB colour with W = 0.
    #[must_use]
    pub const fn rgb(r: f32, g: f32, b: f32) -> Self {
        Self {
            r,
            g,
            b,
            w: 0.0,
            a: 1.0,
        }
    }

    /// As `[r, g, b, w]`, the uniform slot layout of colour params (01 §5.3 stores values as
    /// `[f32; 4]`; alpha travels separately where needed).
    #[must_use]
    pub const fn to_rgbw(self) -> [f32; 4] {
        [self.r, self.g, self.b, self.w]
    }

    /// Rec.709 relative luminance of the RGB part plus W (W in calibrated-white units, 05 §5.3).
    #[must_use]
    pub fn luma(self) -> f32 {
        0.2126 * self.r + 0.7152 * self.g + 0.0722 * self.b + self.w
    }
}

impl Default for LinColor {
    fn default() -> Self {
        Self::BLACK
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serde_defaults_w_and_a() {
        let c: LinColor = serde_json::from_str(r#"{"r":1,"g":0.5,"b":0}"#).unwrap();
        assert_eq!(
            c,
            LinColor {
                r: 1.0,
                g: 0.5,
                b: 0.0,
                w: 0.0,
                a: 1.0
            }
        );
    }

    #[test]
    fn luma_of_white_is_one() {
        assert!((LinColor::WHITE.luma() - 1.0).abs() < 1e-6);
    }
}
