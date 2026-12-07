//! Test patterns (04 §10.8.1, ERRATA E13): the shared request types and the Render-side
//! overlay hook.
//!
//! Output has only wire bytes, so patterns are generated on Render as a master-frame override
//! over the PixelTable indices of the covered devices; the overridden pixels then pass through
//! the scan colour program and pass B like any frame. [`TestPatternOverlay::color`] is that
//! hook: a pure, allocation-free function of the pixel's index within the covered range and
//! the time since the pattern started, capped at `identify_max`.

use lux_core::id::ControllerId;
use lux_core::time::MonoNs;
use serde::{Deserialize, Serialize};

/// A test pattern (shared with 07 R10 `output.test_pattern`; one enum, one shape).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TestPattern {
    /// All red.
    SolidR,
    /// All green.
    SolidG,
    /// All blue.
    SolidB,
    /// All white channel (RGB for RGB fixtures after W folding).
    SolidW,
    /// R, G, B, W on pixels 1–4, then repeat (colour-order check).
    ColorOrder,
    /// One lit pixel in eight, moving at `speed_hz` pixels per second.
    Chase {
        /// Pixels per second.
        speed_hz: f32,
    },
    /// Only pixel `k` (0-based within the covered range) lit white.
    SingleNode {
        /// Pixel index.
        k: u32,
    },
    /// Linear ramp black → white across the range (gamma check, O25).
    GradientRamp,
    /// Port/pixel numbering: every 10th pixel green, every 100th red, others dim blue.
    Count,
    /// Full white (power test). The API requires a confirm token and shows estimated amps
    /// first; the overlay still caps at `identify_max`.
    FullWhite,
}

/// `output.test_pattern` request (07 R10).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TestPatternRequest {
    /// Controller.
    pub controller: ControllerId,
    /// Physical port number (`None` = whole controller).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Pattern.
    pub pattern: TestPattern,
    /// On or off.
    pub on: bool,
    /// Confirm token (required for [`TestPattern::FullWhite`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
}

impl TestPatternRequest {
    /// True if the pattern needs a confirm token that is missing.
    #[must_use]
    pub fn needs_confirmation(&self) -> bool {
        self.on && matches!(self.pattern, TestPattern::FullWhite) && self.confirm.is_none()
    }
}

/// An active overlay over a contiguous range of PixelTable indices.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TestPatternOverlay {
    /// Pattern.
    pub pattern: TestPattern,
    /// First covered PixelTable index.
    pub first: u32,
    /// Covered pixel count.
    pub count: u32,
    /// Start time (chase phase).
    pub since: MonoNs,
    /// Brightness cap (`SafetyCaps.identify_max`, default 0.25), clamped to `[0, 1]`.
    pub max: f32,
}

impl TestPatternOverlay {
    /// The override colour (linear RGBW, `0..=max`) of PixelTable index `pixel` at `now`, or
    /// `None` if `pixel` is outside the overlay (normal content shows). Allocation-free.
    #[must_use]
    pub fn color(&self, pixel: u32, now: MonoNs) -> Option<[f32; 4]> {
        let i = pixel.checked_sub(self.first).filter(|&i| i < self.count)?;
        let max = if self.max.is_finite() {
            self.max.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let c = match self.pattern {
            TestPattern::SolidR => [1.0, 0.0, 0.0, 0.0],
            TestPattern::SolidG => [0.0, 1.0, 0.0, 0.0],
            TestPattern::SolidB => [0.0, 0.0, 1.0, 0.0],
            TestPattern::SolidW => [0.0, 0.0, 0.0, 1.0],
            TestPattern::ColorOrder => {
                let mut c = [0.0; 4];
                c[(i % 4) as usize] = 1.0;
                c
            }
            TestPattern::Chase { speed_hz } => {
                let t = now.0.saturating_sub(self.since.0) as f64 * 1e-9;
                let speed = if speed_hz.is_finite() {
                    f64::from(speed_hz)
                } else {
                    0.0
                };
                // Lit pixel position modulo 8, rounded down.
                let pos = (t * speed).rem_euclid(8.0) as u32;
                if i % 8 == pos {
                    [1.0, 1.0, 1.0, 0.0]
                } else {
                    [0.0; 4]
                }
            }
            TestPattern::SingleNode { k } => {
                if i == k {
                    [1.0, 1.0, 1.0, 0.0]
                } else {
                    [0.0; 4]
                }
            }
            TestPattern::GradientRamp => {
                let v = if self.count > 1 {
                    i as f32 / (self.count - 1) as f32
                } else {
                    1.0
                };
                [v, v, v, 0.0]
            }
            TestPattern::Count => {
                let n = i + 1;
                if n % 100 == 0 {
                    [1.0, 0.0, 0.0, 0.0]
                } else if n % 10 == 0 {
                    [0.0, 1.0, 0.0, 0.0]
                } else {
                    [0.0, 0.0, 0.1, 0.0]
                }
            }
            TestPattern::FullWhite => [1.0, 1.0, 1.0, 1.0],
        };
        Some(c.map(|v| v * max))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::float_cmp)]

    use super::*;

    fn overlay(pattern: TestPattern) -> TestPatternOverlay {
        TestPatternOverlay {
            pattern,
            first: 100,
            count: 16,
            since: MonoNs(1_000_000_000),
            max: 0.25,
        }
    }

    #[test]
    fn covers_only_its_range_and_caps_brightness() {
        let o = overlay(TestPattern::FullWhite);
        assert_eq!(o.color(99, MonoNs(0)), None);
        assert_eq!(o.color(116, MonoNs(0)), None);
        assert_eq!(o.color(100, MonoNs(0)), Some([0.25; 4]));
        let wild = TestPatternOverlay { max: f32::NAN, ..o };
        assert_eq!(wild.color(100, MonoNs(0)), Some([0.0; 4]));
        let over = TestPatternOverlay { max: 7.0, ..o };
        assert_eq!(over.color(100, MonoNs(0)), Some([1.0; 4]));
    }

    #[test]
    fn color_order_and_count() {
        let o = overlay(TestPattern::ColorOrder);
        let q = 0.25;
        assert_eq!(o.color(100, MonoNs(0)), Some([q, 0.0, 0.0, 0.0]));
        assert_eq!(o.color(101, MonoNs(0)), Some([0.0, q, 0.0, 0.0]));
        assert_eq!(o.color(103, MonoNs(0)), Some([0.0, 0.0, 0.0, q]));
        assert_eq!(o.color(104, MonoNs(0)), Some([q, 0.0, 0.0, 0.0]));
        let c = TestPatternOverlay {
            count: 200,
            ..overlay(TestPattern::Count)
        };
        assert_eq!(c.color(100 + 9, MonoNs(0)).unwrap()[1], q);
        assert_eq!(c.color(100 + 99, MonoNs(0)).unwrap()[0], q);
    }

    #[test]
    fn chase_moves_with_time_and_ramp_is_monotone() {
        let o = overlay(TestPattern::Chase { speed_hz: 4.0 });
        let lit = |now: MonoNs| (0..8).find(|&i| o.color(100 + i, now).unwrap()[0] > 0.0);
        assert_eq!(lit(MonoNs(1_000_000_000)), Some(0));
        assert_eq!(lit(MonoNs(1_500_000_000)), Some(2));
        assert_eq!(lit(MonoNs(3_000_000_000)), Some(0), "wraps after 8 pixels");

        let r = overlay(TestPattern::GradientRamp);
        let vals: Vec<f32> = (100..116)
            .map(|p| r.color(p, MonoNs(0)).unwrap()[0])
            .collect();
        assert!(vals.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(vals[0], 0.0);
        assert_eq!(vals[15], 0.25);
    }

    #[test]
    fn request_serde_and_confirmation() {
        let req: TestPatternRequest = serde_json::from_value(serde_json::json!({
            "controller": ControllerId::from_u128(1),
            "pattern": {"kind": "full_white"},
            "on": true,
        }))
        .unwrap();
        assert!(req.needs_confirmation());
        let chase: TestPattern =
            serde_json::from_value(serde_json::json!({"kind": "chase", "speed_hz": 2.0})).unwrap();
        assert_eq!(chase, TestPattern::Chase { speed_hz: 2.0 });
    }
}
