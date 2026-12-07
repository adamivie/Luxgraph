//! IC records (04 §15.1).

use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::layout::{BitDepth, ColorOrder, Emitter};

/// IC slug, e.g. `"ws2812b"` (lowercase, `[a-z0-9_]+`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct IcId(pub String);

impl IcId {
    /// As `&str`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Electrical interface of an IC.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum IcInterface {
    /// Single-wire NRZ (WS281x family).
    OneWireNrz {
        /// Bit rate.
        bit_rate_hz: u32,
        /// T0H.
        t0h_ns: u32,
        /// T1H.
        t1h_ns: u32,
        /// Reset/latch low time.
        reset_us: u32,
        /// Inverted idle level.
        #[serde(default)]
        inverted: bool,
        /// Alternative selectable bit rates.
        #[serde(default)]
        alt_rates_hz: SmallVec<[u32; 2]>,
    },
    /// Clocked SPI (APA102 etc.).
    Spi {
        /// Maximum clock.
        max_clock_hz: u32,
        /// Framing name (`apa102`, `sk9822`, `ws2801`, …).
        framing: String,
    },
    /// Manchester-coded (TLS3001).
    Manchester {
        /// Bit rate.
        bit_rate_hz: u32,
    },
    /// Pseudo-IC for DMX ports / fixtures.
    Dmx512,
    /// The receiver hides the IC (generic entries for WLED and unknown controllers): no
    /// electrical timing is known and no refresh limit is assumed.
    Unspecified,
}

/// Meaning of the white channel(s).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum WhiteSemantics {
    /// No white.
    #[default]
    None,
    /// Single white with optional CCT hint (K).
    W {
        /// Colour temperature hint.
        cct_hint: Option<f32>,
    },
    /// Warm + cool whites.
    WarmCool {
        /// Warm CCT.
        ww_cct: f32,
        /// Cool CCT.
        cw_cct: f32,
    },
    /// Amber.
    Amber,
    /// Warm, cool and amber.
    WarmCoolAmber,
}

/// Timing model used by the refresh-rate calculator.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshModel {
    /// Bits transmitted per IC per frame.
    pub bits_per_ic: u16,
    /// Duration of one bit.
    pub bit_time_ns: u32,
    /// Fixed per-frame overhead (reset/latch).
    pub frame_overhead_us: u32,
}

impl RefreshModel {
    /// Maximum refresh rate for a chain of `ics` ICs (04 §15: frame time =
    /// `ics * bits_per_ic * bit_time + overhead`). Returns `f32::INFINITY` for an empty chain
    /// without overhead.
    #[must_use]
    pub fn max_hz(&self, ics: u32) -> f32 {
        let frame_ns = f64::from(ics) * f64::from(self.bits_per_ic) * f64::from(self.bit_time_ns)
            + f64::from(self.frame_overhead_us) * 1_000.0;
        if frame_ns <= 0.0 {
            f32::INFINITY
        } else {
            (1.0e9 / frame_ns) as f32
        }
    }
}

/// One IC database record (04 §15.1). Optional/advanced fields default so that M0 entries stay
/// small.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IcSpec {
    /// Slug.
    pub id: IcId,
    /// Display name.
    pub name: String,
    /// Alternative names.
    #[serde(default)]
    pub aliases: Vec<String>,
    /// Vendor.
    #[serde(default)]
    pub vendor: Option<String>,
    /// Electrical interface.
    pub interface: IcInterface,
    /// Emitters in native output order (OUT1..OUTn).
    pub emitters: SmallVec<[Emitter; 6]>,
    /// Typical strip wiring order.
    pub default_order: ColorOrder,
    /// Bits per channel on the wire.
    pub wire_depth: BitDepth,
    /// Effective PWM resolution if different.
    #[serde(default)]
    pub pwm_bits: Option<u8>,
    /// PWM frequency.
    #[serde(default)]
    pub pwm_hz: Option<u32>,
    /// Typical supply voltages.
    #[serde(default)]
    pub voltage_v: SmallVec<[f32; 3]>,
    /// Typical full-duty current per channel.
    pub ma_per_channel: f32,
    /// Quiescent current per pixel.
    #[serde(default)]
    pub quiescent_ma: f32,
    /// Pixels per IC (TM1809 = 3).
    #[serde(default = "one_u8")]
    pub pixels_per_ic: u8,
    /// LEDs in series per channel.
    #[serde(default = "one_u8")]
    pub leds_per_channel: u8,
    /// White channel semantics.
    #[serde(default)]
    pub white: WhiteSemantics,
    /// Redundant data line.
    #[serde(default)]
    pub redundant_data: bool,
    /// `(vendor, name)` pairs as other tools call this IC.
    #[serde(default)]
    pub vendor_names: Vec<(String, String)>,
    /// Refresh timing model.
    pub refresh: RefreshModel,
    /// Notes.
    #[serde(default)]
    pub notes: String,
    /// Unverified against datasheet + hardware.
    #[serde(default = "true_bool")]
    pub verify: bool,
    /// Datasheet references.
    #[serde(default)]
    pub sources: Vec<String>,
}

fn one_u8() -> u8 {
    1
}
fn true_bool() -> bool {
    true
}

/// Why an [`IcSpec`] is invalid (see [`IcSpec::validate`]).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum IcSpecError {
    /// The id is not a lowercase slug (`[a-z0-9_]+`).
    #[error("id {0:?} is not a lowercase slug ([a-z0-9_]+)")]
    BadId(String),
    /// No emitters.
    #[error("no emitters")]
    NoEmitters,
    /// `pixels_per_ic` is 0 or does not divide the emitter count.
    #[error("{emitters} emitters cannot be split into {pixels_per_ic} pixel(s) per IC")]
    PixelsPerIc {
        /// Emitter count.
        emitters: usize,
        /// `pixels_per_ic`.
        pixels_per_ic: u8,
    },
    /// The default colour order does not cover the IC's emitters exactly.
    #[error("default order does not match the IC emitters")]
    Order(#[from] OrderError),
    /// A current figure is negative or not finite.
    #[error("invalid current figure")]
    Current,
}

/// Why a colour order cannot be applied to an emitter set.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OrderError {
    /// The wire order has a different number of channels than the IC has emitters.
    #[error("order has {order} channel(s), the IC has {ic} emitter(s) per pixel")]
    Count {
        /// Channels in the order.
        order: usize,
        /// Emitters per pixel.
        ic: usize,
    },
    /// The wire order names an emitter the IC does not have (or names one twice).
    #[error("order names emitter {0:?}, which the IC does not have (or names it twice)")]
    Emitter(Emitter),
}

/// Checks that `wire` is a permutation of `ic` (constant `Fixed` slots are allowed in a
/// `Custom` order and are not matched against the IC).
///
/// # Errors
/// [`OrderError`] on a count or emitter mismatch.
pub fn check_order(wire: &[Emitter], ic: &[Emitter]) -> Result<(), OrderError> {
    let colour: usize = wire
        .iter()
        .filter(|e| !matches!(e, Emitter::Fixed(_)))
        .count();
    if colour != ic.len() {
        return Err(OrderError::Count {
            order: colour,
            ic: ic.len(),
        });
    }
    for (i, e) in wire.iter().enumerate() {
        if matches!(e, Emitter::Fixed(_)) {
            continue;
        }
        if !ic.contains(e) || wire[..i].contains(e) {
            return Err(OrderError::Emitter(*e));
        }
    }
    Ok(())
}

impl IcSpec {
    /// Validates the record (database load time).
    ///
    /// # Errors
    /// The first [`IcSpecError`] found.
    pub fn validate(&self) -> Result<(), IcSpecError> {
        let id = self.id.as_str();
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(IcSpecError::BadId(id.to_owned()));
        }
        if self.emitters.is_empty() {
            return Err(IcSpecError::NoEmitters);
        }
        let ppi = usize::from(self.pixels_per_ic);
        if ppi == 0 || !self.emitters.len().is_multiple_of(ppi) {
            return Err(IcSpecError::PixelsPerIc {
                emitters: self.emitters.len(),
                pixels_per_ic: self.pixels_per_ic,
            });
        }
        let px = self.pixel_emitters();
        check_order(&self.default_order.wire_order(px), px)?;
        if !(self.ma_per_channel.is_finite() && self.ma_per_channel >= 0.0)
            || !(self.quiescent_ma.is_finite() && self.quiescent_ma >= 0.0)
        {
            return Err(IcSpecError::Current);
        }
        Ok(())
    }

    /// Per-pixel wire layout with `order` (port colour order, else `default_order`) and
    /// `depth` (else `wire_depth`). 04 §4.3: `color_order ?? ic.default_order`.
    ///
    /// # Errors
    /// [`OrderError`] if the order does not cover the pixel's emitters exactly.
    pub fn layout(
        &self,
        order: Option<&ColorOrder>,
        depth: Option<BitDepth>,
    ) -> Result<crate::layout::ChannelLayout, OrderError> {
        let px = self.pixel_emitters();
        let wire = order.unwrap_or(&self.default_order).wire_order(px);
        check_order(&wire, px)?;
        Ok(crate::layout::ChannelLayout::new(
            wire,
            depth.unwrap_or(self.wire_depth),
        ))
    }

    /// Emitters of one pixel (the first `channels()` of `emitters`).
    #[must_use]
    pub fn pixel_emitters(&self) -> &[Emitter] {
        let n = self.channels().min(self.emitters.len());
        &self.emitters[..n]
    }

    /// Number of colour channels per pixel.
    #[must_use]
    pub fn channels(&self) -> usize {
        self.emitters.len() / usize::from(self.pixels_per_ic.max(1))
    }

    /// Maximum refresh rate for `pixels` pixels on one chain.
    #[must_use]
    pub fn max_hz(&self, pixels: u32) -> f32 {
        let ics = pixels.div_ceil(u32::from(self.pixels_per_ic.max(1)));
        self.refresh.max_hz(ics)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ws2812_refresh() {
        // 24 bits × 1.25 µs per pixel + 280 µs reset: 680 px → 20.68 ms → ~48 Hz.
        let r = RefreshModel {
            bits_per_ic: 24,
            bit_time_ns: 1250,
            frame_overhead_us: 280,
        };
        let hz = r.max_hz(680);
        assert!((hz - 48.35).abs() < 0.1, "{hz}");
        assert!(
            RefreshModel {
                bits_per_ic: 0,
                bit_time_ns: 0,
                frame_overhead_us: 0
            }
            .max_hz(0)
            .is_infinite()
        );
    }
}
