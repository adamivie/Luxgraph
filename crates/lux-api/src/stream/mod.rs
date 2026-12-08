//! LXB1 binary stream framing (01 §10.8). Every binary WebSocket message starts with a
//! 32-byte little-endian header:
//!
//! | Off | Size | Field |
//! |---|---|---|
//! | 0 | 4 | magic `LXB1` |
//! | 4 | 1 | kind |
//! | 5 | 1 | flags |
//! | 6 | 2 | stream_id |
//! | 8 | 4 | seq |
//! | 12 | 4 | epoch (low 32 bits) |
//! | 16 | 8 | frame_time_ns |
//! | 24 | 4 | payload_len |
//! | 28 | 2 | chunk_index |
//! | 30 | 2 | chunk_count |
//!
//! Large frames split into ≤ 1 MiB chunks. Upload chunks (01 §10.10) use kind `0x80` with the
//! upload id in `stream_id`.
//!
//! | Submodule | Contents |
//! |---|---|
//! | [`frame`] | splitting an encoded frame into LXB1 messages, and the [`frame::Reassembler`] |
//! | [`image`] | the `surface` / `node_tap` payload: image sub-header and codecs |
//! | [`pixels`] | the `pixels` payload: sub-header, pixel formats, raw / lz4 / delta_lz4 encoder and decoder |
//! | [`telemetry`] | the `telemetry_frames` payload: per-frame `FrameStats` records with per-node CPU / GPU timings |
//! | [`values`] | the `values` payload: changed-slot encoder with periodic keyframes, decoder |
//!
//! Wire contract (shared with the Studio decoder, `apps/studio/tests/fixtures/lxb1/README.md`):
//! the 12-byte `pixels` sub-header is never compressed; with `lz4` the rest is one LZ4 block
//! (`lz4_flex::block`, no size prefix) whose decompressed size is `count × bytes_per_pixel`;
//! with `delta` the decompressed bytes are XORed with the last keyframe's pixel bytes of the
//! same stream; compression and delta apply to the whole frame, which is then chunked. All
//! chunks of a frame carry the same `seq`, `epoch`, `frame_time_ns` and frame flags; the last
//! one also carries `LAST_CHUNK`.

pub mod frame;
pub mod image;
pub mod pixels;
pub mod telemetry;
pub mod values;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Header size in bytes.
pub const HEADER_LEN: usize = 32;
/// Magic.
pub const MAGIC: [u8; 4] = *b"LXB1";
/// Maximum payload bytes per chunk.
pub const MAX_CHUNK: usize = 1 << 20;
/// Maximum chunks per frame (32 MiB server → client message limit / 1 MiB, with headroom; the
/// Studio reassembler rejects more than 64).
pub const MAX_CHUNKS: usize = 64;

/// Stream kind byte.
#[derive(
    Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum StreamKind {
    /// Pixel frames.
    Pixels = 1,
    /// Video surface.
    Surface = 2,
    /// Node tap.
    NodeTap = 3,
    /// Slot values.
    Values = 4,
    /// Meters.
    Meters = 5,
    /// Audio features.
    Audio = 6,
    /// Per-frame telemetry.
    #[serde(rename = "telemetry_frames")]
    Telemetry = 7,
    /// Client → server asset upload chunk.
    UploadChunk = 0x80,
}

impl StreamKind {
    /// Decode a kind byte.
    #[must_use]
    pub const fn from_u8(b: u8) -> Option<Self> {
        Some(match b {
            1 => Self::Pixels,
            2 => Self::Surface,
            3 => Self::NodeTap,
            4 => Self::Values,
            5 => Self::Meters,
            6 => Self::Audio,
            7 => Self::Telemetry,
            0x80 => Self::UploadChunk,
            _ => return None,
        })
    }

    /// The kind byte.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Header flag bits.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct FrameFlags(pub u8);

impl FrameFlags {
    /// Keyframe.
    pub const KEYFRAME: u8 = 1 << 0;
    /// Payload is lz4-compressed.
    pub const LZ4: u8 = 1 << 1;
    /// Delta vs previous keyframe (XOR before lz4).
    pub const DELTA: u8 = 1 << 2;
    /// Last chunk of a frame.
    pub const LAST_CHUNK: u8 = 1 << 3;
    /// Frozen / blackout indicator.
    pub const FROZEN: u8 = 1 << 4;

    /// Test a bit.
    #[must_use]
    pub const fn has(self, bit: u8) -> bool {
        self.0 & bit != 0
    }

    /// `self` with `bit` set.
    #[must_use]
    pub const fn with(self, bit: u8) -> Self {
        Self(self.0 | bit)
    }
}

/// A decoded LXB1 header.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Lxb1Header {
    /// Kind.
    pub kind: StreamKind,
    /// Flags.
    pub flags: FrameFlags,
    /// Stream id (or upload id for kind `0x80`).
    pub stream_id: u16,
    /// Per-stream sequence (wraps).
    pub seq: u32,
    /// Low 32 bits of the show epoch.
    pub epoch_lo: u32,
    /// Engine `MonoNs` of the frame.
    pub frame_time_ns: u64,
    /// Bytes after the header.
    pub payload_len: u32,
    /// Chunk index.
    pub chunk_index: u16,
    /// Chunk count (≥ 1).
    pub chunk_count: u16,
}

/// Header decode failure.
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Lxb1Error {
    /// Fewer than 32 bytes.
    #[error("LXB1 frame shorter than the 32-byte header")]
    Short,
    /// Wrong magic.
    #[error("bad LXB1 magic")]
    BadMagic,
    /// Unknown kind byte.
    #[error("unknown LXB1 kind {0}")]
    UnknownKind(u8),
    /// `payload_len` does not match the message length.
    #[error("LXB1 payload length mismatch")]
    LengthMismatch,
    /// `chunk_count` is 0, larger than [`MAX_CHUNKS`], or `chunk_index >= chunk_count`.
    #[error("LXB1 chunk index/count out of range")]
    BadChunk,
    /// A chunk carries more than [`MAX_CHUNK`] payload bytes.
    #[error("LXB1 chunk larger than 1 MiB")]
    ChunkTooLarge,
    /// A frame needs more than [`MAX_CHUNKS`] chunks.
    #[error("LXB1 frame needs more than {MAX_CHUNKS} chunks")]
    FrameTooLarge,
    /// A payload is shorter than its kind's fixed layout, or inconsistent with it.
    #[error("LXB1 payload malformed: {0}")]
    Payload(&'static str),
}

impl Lxb1Header {
    /// Encode into the first 32 bytes of `out`.
    #[must_use]
    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut b = [0u8; HEADER_LEN];
        b[0..4].copy_from_slice(&MAGIC);
        b[4] = self.kind as u8;
        b[5] = self.flags.0;
        b[6..8].copy_from_slice(&self.stream_id.to_le_bytes());
        b[8..12].copy_from_slice(&self.seq.to_le_bytes());
        b[12..16].copy_from_slice(&self.epoch_lo.to_le_bytes());
        b[16..24].copy_from_slice(&self.frame_time_ns.to_le_bytes());
        b[24..28].copy_from_slice(&self.payload_len.to_le_bytes());
        b[28..30].copy_from_slice(&self.chunk_index.to_le_bytes());
        b[30..32].copy_from_slice(&self.chunk_count.to_le_bytes());
        b
    }

    /// Decode the header of a whole binary message and check `payload_len`.
    ///
    /// # Errors
    /// [`Lxb1Error`].
    pub fn decode(msg: &[u8]) -> Result<Self, Lxb1Error> {
        let Some(b) = msg.get(..HEADER_LEN) else {
            return Err(Lxb1Error::Short);
        };
        if b[0..4] != MAGIC {
            return Err(Lxb1Error::BadMagic);
        }
        let kind = StreamKind::from_u8(b[4]).ok_or(Lxb1Error::UnknownKind(b[4]))?;
        let u16_at = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
        let u32_at = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        let mut t = [0u8; 8];
        t.copy_from_slice(&b[16..24]);
        let h = Self {
            kind,
            flags: FrameFlags(b[5]),
            stream_id: u16_at(6),
            seq: u32_at(8),
            epoch_lo: u32_at(12),
            frame_time_ns: u64::from_le_bytes(t),
            payload_len: u32_at(24),
            chunk_index: u16_at(28),
            chunk_count: u16_at(30),
        };
        if usize::try_from(h.payload_len).ok() != Some(msg.len() - HEADER_LEN) {
            return Err(Lxb1Error::LengthMismatch);
        }
        Ok(h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn golden_header_bytes() {
        let h = Lxb1Header {
            kind: StreamKind::Pixels,
            flags: FrameFlags(FrameFlags::KEYFRAME | FrameFlags::LZ4 | FrameFlags::LAST_CHUNK),
            stream_id: 0x0203,
            seq: 0x0405_0607,
            epoch_lo: 0x0809_0A0B,
            frame_time_ns: 0x1011_1213_1415_1617,
            payload_len: 3,
            chunk_index: 0,
            chunk_count: 1,
        };
        let bytes = h.encode();
        let golden: [u8; 32] = [
            b'L', b'X', b'B', b'1', 0x01, 0x0B, 0x03, 0x02, 0x07, 0x06, 0x05, 0x04, 0x0B, 0x0A,
            0x09, 0x08, 0x17, 0x16, 0x15, 0x14, 0x13, 0x12, 0x11, 0x10, 0x03, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x01, 0x00,
        ];
        assert_eq!(bytes, golden);
        let mut msg = bytes.to_vec();
        msg.extend_from_slice(&[9, 9, 9]);
        assert_eq!(Lxb1Header::decode(&msg), Ok(h));
        assert_eq!(Lxb1Header::decode(&msg[..31]), Err(Lxb1Error::Short));
        assert_eq!(
            Lxb1Header::decode(&msg[..34]),
            Err(Lxb1Error::LengthMismatch)
        );
        msg[4] = 0x42;
        assert_eq!(Lxb1Header::decode(&msg), Err(Lxb1Error::UnknownKind(0x42)));
        msg[0] = b'X';
        assert_eq!(Lxb1Header::decode(&msg), Err(Lxb1Error::BadMagic));
    }
}
