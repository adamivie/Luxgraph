//! DDP (Distributed Display Protocol, 3waylabs) packet layout (04 §8.3b).
//!
//! Header (10 bytes, 14 with timecode), all multi-byte fields MSB first:
//!
//! | Byte | Field |
//! |---|---|
//! | 0 | flags `V V x T S R Q P` (version 1 = `01`) |
//! | 1 | `x x x x n n n n`: sequence 1..=15, 0 = unused |
//! | 2 | data type `C R TTT SSS` |
//! | 3 | source/destination id |
//! | 4..8 | data offset in bytes |
//! | 8..10 | data length in bytes |
//! | 10..14 | timecode (only with the T flag; middle 32 bits of NTP time) |
//!
//! Writers fill caller-provided buffers and never allocate.

use super::EncodeError;

/// UDP port displays listen on.
pub const PORT: u16 = 4048;
/// Header length without timecode.
pub const HEADER_LEN: usize = 10;
/// Header length with timecode.
pub const HEADER_LEN_TIMECODE: usize = 14;
/// Default payload per packet: 480 RGB / 360 RGBW pixels, divisible by 3, 4, 6 and 8.
pub const DEFAULT_MAX_PAYLOAD: u16 = 1440;
/// Largest payload that still fits a 1500-byte Ethernet MTU with IPv4 + UDP and a 14-byte header.
pub const MAX_PAYLOAD: u16 = 1500 - 20 - 8 - HEADER_LEN_TIMECODE as u16;

/// Offset of the flags byte (push is patched per send when needed, 04 §8.8).
pub const FLAGS_OFFSET: usize = 0;
/// Offset of the sequence byte.
pub const SEQUENCE_OFFSET: usize = 1;

/// Flag bits of byte 0.
pub mod flags {
    /// Version bits mask.
    pub const VERSION_MASK: u8 = 0xC0;
    /// Version 1 (`01` in the top bits).
    pub const VERSION_1: u8 = 0x40;
    /// Timecode field present.
    pub const TIMECODE: u8 = 0x10;
    /// Data comes from storage.
    pub const STORAGE: u8 = 0x08;
    /// Reply to a query.
    pub const REPLY: u8 = 0x04;
    /// Query.
    pub const QUERY: u8 = 0x02;
    /// Push: display the buffer now (or marks the last packet of a reply).
    pub const PUSH: u8 = 0x01;
}

/// Well-known destination ids.
pub mod id {
    /// Default output device.
    pub const DEFAULT: u8 = 1;
    /// JSON control (read/write).
    pub const CONTROL: u8 = 246;
    /// JSON config (read/write).
    pub const CONFIG: u8 = 250;
    /// JSON status (read only).
    pub const STATUS: u8 = 251;
    /// DMX transit.
    pub const DMX: u8 = 254;
    /// All devices.
    pub const ALL: u8 = 255;
}

/// Pixel element type (`TTT` bits of the data type byte).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum PixelType {
    /// Undefined.
    Undefined = 0,
    /// RGB.
    Rgb = 1,
    /// HSL.
    Hsl = 2,
    /// RGBW.
    Rgbw = 3,
    /// Grayscale.
    Grayscale = 4,
}

/// Data type byte for a standard type: `0 0 TTT SSS` where `SSS` encodes bits per element
/// (1, 4, 8, 16, 24, 32 → 1..=6). Returns `None` for unsupported element sizes.
///
/// RGB 8-bit = `0x0B`, RGBW 8-bit = `0x1B`, RGB 16-bit = `0x0C`.
#[must_use]
pub const fn data_type(ty: PixelType, bits_per_element: u8) -> Option<u8> {
    let sss = match bits_per_element {
        1 => 1,
        4 => 2,
        8 => 3,
        16 => 4,
        24 => 5,
        32 => 6,
        _ => return None,
    };
    Some(((ty as u8) << 3) | sss)
}

/// Legacy data-type value used by many deployed senders (and accepted by WLED) for RGB 8-bit.
pub const DATA_TYPE_LEGACY_RGB: u8 = 0x01;

/// Next sequence number: cycles 1..=15 (0 means "unused").
#[inline]
#[must_use]
pub const fn next_sequence(seq: u8) -> u8 {
    if seq >= 15 { 1 } else { seq + 1 }
}

/// Largest per-packet payload that is a whole number of pixels: the greatest multiple of
/// `bytes_per_px` not above `max_payload` (`max_payload` itself if `bytes_per_px` is 0 or
/// larger than it), so pixels never straddle packets.
#[must_use]
pub const fn chunk_len(max_payload: u16, bytes_per_px: u16) -> u16 {
    if bytes_per_px == 0 || bytes_per_px > max_payload {
        max_payload
    } else {
        max_payload - max_payload % bytes_per_px
    }
}

/// Fields of a DDP header.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Header {
    /// `S R Q P` flag bits ([`flags::PUSH`], …). The version bits are always written as 1,
    /// the reserved bit as 0, and [`flags::TIMECODE`] follows `timecode`.
    pub flags: u8,
    /// Sequence (1..=15, 0 = unused); upper bits are written as 0.
    pub sequence: u8,
    /// Data type byte.
    pub data_type: u8,
    /// Destination id.
    pub id: u8,
    /// Byte offset of the data in the display's buffer.
    pub offset: u32,
    /// Data length in bytes.
    pub length: u16,
    /// Timecode (middle 32 bits of NTP time), if any.
    pub timecode: Option<u32>,
}

impl Header {
    /// Encoded header length.
    #[must_use]
    pub const fn len(&self) -> usize {
        if self.timecode.is_some() {
            HEADER_LEN_TIMECODE
        } else {
            HEADER_LEN
        }
    }

    /// Always false (a header is never empty); present for API symmetry with `len`.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        false
    }

    /// Writes the header.
    ///
    /// # Errors
    /// [`EncodeError::BufferTooSmall`].
    pub fn write(&self, out: &mut [u8]) -> Result<usize, EncodeError> {
        let n = self.len();
        if out.len() < n {
            return Err(EncodeError::BufferTooSmall {
                need: n,
                have: out.len(),
            });
        }
        let mut f = flags::VERSION_1
            | (self.flags & (flags::STORAGE | flags::REPLY | flags::QUERY | flags::PUSH));
        if self.timecode.is_some() {
            f |= flags::TIMECODE;
        }
        out[0] = f;
        out[1] = self.sequence & 0x0F;
        out[2] = self.data_type;
        out[3] = self.id;
        out[4..8].copy_from_slice(&self.offset.to_be_bytes());
        out[8..10].copy_from_slice(&self.length.to_be_bytes());
        if let Some(tc) = self.timecode {
            out[10..14].copy_from_slice(&tc.to_be_bytes());
        }
        Ok(n)
    }
}

/// Writes a complete data packet (`h.length` is taken from `data.len()`).
///
/// # Errors
/// [`EncodeError::BufferTooSmall`] or [`EncodeError::InvalidLength`] (more than 65535 bytes).
pub fn write_packet(out: &mut [u8], h: &Header, data: &[u8]) -> Result<usize, EncodeError> {
    let length = u16::try_from(data.len()).map_err(|_| EncodeError::InvalidLength {
        len: data.len(),
        what: "DDP data length must fit 16 bits",
    })?;
    let h = Header { length, ..*h };
    let total = h.len() + data.len();
    if out.len() < total {
        return Err(EncodeError::BufferTooSmall {
            need: total,
            have: out.len(),
        });
    }
    let hl = h.write(out)?;
    out[hl..total].copy_from_slice(data);
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_types() {
        assert_eq!(data_type(PixelType::Rgb, 8), Some(0x0B));
        assert_eq!(data_type(PixelType::Rgbw, 8), Some(0x1B));
        assert_eq!(data_type(PixelType::Rgb, 16), Some(0x0C));
        assert_eq!(data_type(PixelType::Grayscale, 8), Some(0x23));
        assert_eq!(data_type(PixelType::Rgb, 12), None);
    }

    #[test]
    fn sequence_cycles() {
        assert_eq!(next_sequence(0), 1);
        assert_eq!(next_sequence(14), 15);
        assert_eq!(next_sequence(15), 1);
    }

    #[test]
    fn chunks() {
        assert_eq!(chunk_len(1440, 3), 1440);
        assert_eq!(chunk_len(1440, 4), 1440);
        assert_eq!(chunk_len(1450, 3), 1449);
        assert_eq!(chunk_len(1450, 4), 1448);
        assert_eq!(chunk_len(1450, 0), 1450);
        assert_eq!(chunk_len(2, 3), 2);
        assert_eq!(MAX_PAYLOAD, 1458);
    }

    #[test]
    fn header_masks_reserved_bits() {
        let mut b = [0u8; 14];
        let h = Header {
            flags: 0xFF,
            sequence: 0xF3,
            data_type: 0x0B,
            id: 1,
            offset: 0,
            length: 0,
            timecode: None,
        };
        assert_eq!(h.write(&mut b), Ok(10));
        assert_eq!(b[0], 0x40 | 0x0F, "version forced to 1, T follows timecode");
        assert_eq!(b[1], 3);
        assert!(h.write(&mut b[..9]).is_err());
        assert!(write_packet(&mut b, &h, &[1, 2, 3, 4, 5]).is_err());
    }
}
