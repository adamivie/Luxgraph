//! The `surface` / `node_tap` payload (01 §10.8): a 6-byte image sub-header followed by the
//! image bytes.
//!
//! | Off | Size | Field |
//! |---|---|---|
//! | 0 | 2 | `w` (u16 LE) |
//! | 2 | 2 | `h` (u16 LE) |
//! | 4 | 1 | codec ([`ImageCodec`]) |
//! | 5 | 1 | quality (0 for raw codecs) |
//! | 6 | … | image bytes |
//!
//! Raw codecs carry exactly `w × h × bytes_per_texel` bytes, rows top to bottom, texels left to
//! right:
//!
//! * [`ImageCodec::Rgba8`] (1): sRGB8 colour with straight 8-bit alpha (`0` where no pixel of
//!   the stage falls in the texel);
//! * [`ImageCodec::RgbaF32`] (16, LuxGraph extension for `node_tap` `"scalar"` previews): linear
//!   `f32 × 4` little endian, unclamped; a scalar preview is a 1 × 1 image holding the port's
//!   control value `[v0, v1, v2, v3]`.
//!
//! Every `node_tap` frame is a keyframe (no delta, no compression).

use super::Lxb1Error;

/// Image sub-header length in bytes.
pub const IMAGE_HEADER_LEN: usize = 6;

/// Image codec byte of the `surface` / `node_tap` payload.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
#[non_exhaustive]
pub enum ImageCodec {
    /// sRGB8 RGBA, raw.
    Rgba8 = 1,
    /// JPEG (M3+, not produced yet).
    Jpeg = 2,
    /// WebP (M3+, not produced yet).
    Webp = 3,
    /// H.264 Annex B (M3+, not produced yet).
    H264 = 4,
    /// Linear `f32 × 4` RGBA, raw (scalar `node_tap` previews).
    RgbaF32 = 16,
}

impl ImageCodec {
    /// Decode a codec byte.
    #[must_use]
    pub const fn from_u8(b: u8) -> Option<Self> {
        Some(match b {
            1 => Self::Rgba8,
            2 => Self::Jpeg,
            3 => Self::Webp,
            4 => Self::H264,
            16 => Self::RgbaF32,
            _ => return None,
        })
    }

    /// Bytes per texel of a raw codec (`None` for compressed codecs).
    #[must_use]
    pub const fn raw_texel_bytes(self) -> Option<usize> {
        match self {
            Self::Rgba8 => Some(4),
            Self::RgbaF32 => Some(16),
            Self::Jpeg | Self::Webp | Self::H264 => None,
        }
    }
}

/// The image sub-header.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ImageHeader {
    /// Width in texels.
    pub w: u16,
    /// Height in texels.
    pub h: u16,
    /// Codec.
    pub codec: ImageCodec,
    /// Encoder quality (0 for raw codecs).
    pub quality: u8,
}

impl ImageHeader {
    /// The 6 header bytes.
    #[must_use]
    pub fn encode(&self) -> [u8; IMAGE_HEADER_LEN] {
        let w = self.w.to_le_bytes();
        let h = self.h.to_le_bytes();
        [w[0], w[1], h[0], h[1], self.codec as u8, self.quality]
    }

    /// Byte length of the image data of a raw codec (`None` for compressed codecs).
    #[must_use]
    pub fn raw_len(&self) -> Option<usize> {
        self.codec
            .raw_texel_bytes()
            .map(|b| usize::from(self.w) * usize::from(self.h) * b)
    }

    /// Splits a whole `surface` / `node_tap` payload into header and image bytes. For raw
    /// codecs the image length is checked against `w × h`.
    ///
    /// # Errors
    /// [`Lxb1Error::Payload`] if the payload is shorter than the header, names an unknown
    /// codec, or its raw image length does not match.
    pub fn split(payload: &[u8]) -> Result<(Self, &[u8]), Lxb1Error> {
        let Some((head, data)) = payload.split_first_chunk::<IMAGE_HEADER_LEN>() else {
            return Err(Lxb1Error::Payload("image payload shorter than its header"));
        };
        let codec =
            ImageCodec::from_u8(head[4]).ok_or(Lxb1Error::Payload("unknown image codec"))?;
        let header = Self {
            w: u16::from_le_bytes([head[0], head[1]]),
            h: u16::from_le_bytes([head[2], head[3]]),
            codec,
            quality: head[5],
        };
        if header.raw_len().is_some_and(|n| n != data.len()) {
            return Err(Lxb1Error::Payload("raw image length does not match w × h"));
        }
        Ok((header, data))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn golden_header_and_round_trip() {
        let h = ImageHeader {
            w: 0x0102,
            h: 3,
            codec: ImageCodec::Rgba8,
            quality: 0,
        };
        assert_eq!(h.encode(), [0x02, 0x01, 0x03, 0x00, 0x01, 0x00]);
        let mut payload = h.encode().to_vec();
        payload.extend(std::iter::repeat_n(7u8, 0x0102 * 3 * 4));
        let (back, data) = ImageHeader::split(&payload).unwrap();
        assert_eq!(back, h);
        assert_eq!(data.len(), 0x0102 * 3 * 4);
    }

    #[test]
    fn malformed_payloads_are_rejected() {
        assert!(ImageHeader::split(&[1, 0, 1]).is_err());
        assert!(ImageHeader::split(&[1, 0, 1, 0, 99, 0]).is_err());
        // 1 × 1 rgba8 needs 4 bytes.
        assert!(ImageHeader::split(&[1, 0, 1, 0, 1, 0, 9, 9, 9]).is_err());
        let scalar = ImageHeader {
            w: 1,
            h: 1,
            codec: ImageCodec::RgbaF32,
            quality: 0,
        };
        let mut p = scalar.encode().to_vec();
        p.extend_from_slice(&[0u8; 16]);
        assert_eq!(ImageHeader::split(&p).unwrap().1.len(), 16);
        // Compressed codecs carry any length.
        assert!(ImageHeader::split(&[4, 0, 4, 0, 2, 80, 1, 2, 3]).is_ok());
    }
}
