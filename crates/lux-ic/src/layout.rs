//! Wire vocabulary: emitters, colour orders, bit depths and per-pixel channel layouts
//! (04 §4.4, §15.1).

use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

/// A logical output channel of a pixel (04 §4.4).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Emitter {
    /// Red.
    R,
    /// Green.
    G,
    /// Blue.
    B,
    /// White (single white channel).
    W,
    /// Warm white.
    Ww,
    /// Cool white.
    Cw,
    /// Amber.
    A,
    /// Ultraviolet.
    Uv,
    /// Lime.
    Lime,
    /// Constant byte (e.g. a fixture dimmer channel fixed at 255).
    Fixed(u8),
}

/// Order of colour channels on the wire. Applies to the IC's emitters; `Custom` lists them
/// explicitly (e.g. RGBW orders).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ColorOrder {
    /// R, G, B.
    Rgb,
    /// R, B, G.
    Rbg,
    /// G, R, B.
    Grb,
    /// G, B, R.
    Gbr,
    /// B, R, G.
    Brg,
    /// B, G, R.
    Bgr,
    /// Explicit emitter order (e.g. `[G, R, B, W]` for GRBW).
    Custom(SmallVec<[Emitter; 6]>),
}

impl ColorOrder {
    /// The emitter sequence on the wire for an RGB(+extra) IC. Named orders permute R, G, B
    /// and append any non-RGB emitters of `ic_emitters` in their native order (so `Grb` on an
    /// RGBW chip means G, R, B, W).
    #[must_use]
    pub fn wire_order(&self, ic_emitters: &[Emitter]) -> SmallVec<[Emitter; 6]> {
        use Emitter::{B, G, R};
        let rgb: [Emitter; 3] = match self {
            Self::Custom(v) => return v.clone(),
            Self::Rgb => [R, G, B],
            Self::Rbg => [R, B, G],
            Self::Grb => [G, R, B],
            Self::Gbr => [G, B, R],
            Self::Brg => [B, R, G],
            Self::Bgr => [B, G, R],
        };
        let mut out: SmallVec<[Emitter; 6]> = SmallVec::new();
        out.extend(rgb.into_iter().filter(|e| ic_emitters.contains(e)));
        out.extend(
            ic_emitters
                .iter()
                .copied()
                .filter(|e| !matches!(e, R | G | B)),
        );
        out
    }
}

/// Bits per channel on the wire.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BitDepth {
    /// 8-bit.
    B8,
    /// 16-bit, MSB first.
    B16,
}

impl BitDepth {
    /// Bytes per channel.
    #[must_use]
    pub const fn bytes(self) -> u8 {
        match self {
            Self::B8 => 1,
            Self::B16 => 2,
        }
    }
}

/// Per-pixel output layout: which emitter goes in which wire slot (04 §4.4).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChannelLayout {
    /// Logical emitter per output slot, in wire order.
    pub emitters: SmallVec<[Emitter; 6]>,
    /// Bit depth.
    pub depth: BitDepth,
    /// Bytes per pixel (`emitters.len() * depth.bytes()`).
    pub bytes_per_px: u8,
}

impl ChannelLayout {
    /// Layout from an emitter order and depth.
    #[must_use]
    pub fn new(emitters: SmallVec<[Emitter; 6]>, depth: BitDepth) -> Self {
        let n = u8::try_from(emitters.len()).unwrap_or(u8::MAX);
        Self {
            bytes_per_px: n.saturating_mul(depth.bytes()),
            emitters,
            depth,
        }
    }

    /// True if the layout has a white channel.
    #[must_use]
    pub fn has_white(&self) -> bool {
        self.emitters
            .iter()
            .any(|e| matches!(e, Emitter::W | Emitter::Ww | Emitter::Cw))
    }
}

#[cfg(test)]
mod tests {
    use smallvec::smallvec;

    use super::*;

    #[test]
    fn named_orders() {
        use Emitter::*;
        assert_eq!(
            ColorOrder::Grb.wire_order(&[R, G, B]).as_slice(),
            &[G, R, B]
        );
        assert_eq!(
            ColorOrder::Grb.wire_order(&[R, G, B, W]).as_slice(),
            &[G, R, B, W]
        );
        let custom = ColorOrder::Custom(smallvec![W, R, G, B]);
        assert_eq!(custom.wire_order(&[R, G, B, W]).as_slice(), &[W, R, G, B]);
        let l = ChannelLayout::new(smallvec![G, R, B, W], BitDepth::B16);
        assert_eq!(l.bytes_per_px, 8);
        assert!(l.has_white());
    }
}
