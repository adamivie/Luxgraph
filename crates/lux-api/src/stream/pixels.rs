//! The `pixels` stream payload (01 §10.8, kind 1).
//!
//! ```text
//! u32 first_pixel | u32 count | u8 format | u8 tap | u16 decimate | pixel data …
//! ```
//!
//! Pixel data is `count × bytes_per_pixel(format)` bytes in PixelTable order. With
//! [`FrameFlags::LZ4`] the data (never the 12-byte sub-header) is one LZ4 block; with
//! [`FrameFlags::DELTA`] the decompressed data is XORed with the pixel bytes of the last
//! keyframe of the stream (same `first_pixel`, `count` and `format`). A keyframe is sent on
//! the first frame, every [`KEYFRAME_INTERVAL_NS`], on an epoch change, when the sub-header's
//! layout changes and on `stream.update {force_keyframe}` (07 R3). `raw` and `lz4` frames are
//! self-contained and always flagged as keyframes.

use std::sync::{Arc, OnceLock};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::frame::{FrameMeta, split};
use super::{FrameFlags, Lxb1Error, Lxb1Header, MAX_CHUNK, StreamKind};

/// Length of the uncompressed sub-header.
pub const SUB_HEADER_LEN: usize = 12;
/// Keyframe period of `delta_lz4` streams (01 §10.8).
pub const KEYFRAME_INTERVAL_NS: u64 = 2_000_000_000;

/// Pixel format byte.
#[derive(
    Copy,
    Clone,
    Debug,
    Default,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    Deserialize,
    specta::Type,
    JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum PixelFormat {
    /// sRGB, 8 bits per channel (white folded into RGB).
    #[default]
    Rgb8 = 1,
    /// sRGB 5-6-5, little-endian `u16` (white folded into RGB).
    Rgb565 = 2,
    /// sRGB 8 bits per channel plus the white channel.
    Rgbw8 = 3,
    /// Linear RGB as IEEE half floats, little-endian (white folded into RGB).
    Rgb16f = 4,
}

impl PixelFormat {
    /// Bytes per pixel.
    #[must_use]
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgb8 => 3,
            Self::Rgb565 => 2,
            Self::Rgbw8 => 4,
            Self::Rgb16f => 6,
        }
    }

    /// Decode the format byte.
    #[must_use]
    pub const fn from_u8(b: u8) -> Option<Self> {
        Some(match b {
            1 => Self::Rgb8,
            2 => Self::Rgb565,
            3 => Self::Rgbw8,
            4 => Self::Rgb16f,
            _ => return None,
        })
    }
}

/// Tap byte (which picture of the frame the stream carries).
#[derive(
    Copy,
    Clone,
    Debug,
    Default,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    Deserialize,
    specta::Type,
    JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum PixelTap {
    /// Master frame, linear → sRGB8.
    #[default]
    Master = 0,
    /// Post-pipeline wire values.
    Wire = 1,
    /// One mixer track's output (the track is named in the stream params).
    Track = 2,
    /// Emitted light after the colour pipeline (07 R4).
    OutputLight = 3,
}

impl PixelTap {
    /// Decode the tap byte.
    #[must_use]
    pub const fn from_u8(b: u8) -> Option<Self> {
        Some(match b {
            0 => Self::Master,
            1 => Self::Wire,
            2 => Self::Track,
            3 => Self::OutputLight,
            _ => return None,
        })
    }
}

/// Payload encoding requested in `stream.open` (`params.encoding`).
#[derive(
    Copy,
    Clone,
    Debug,
    Default,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    Deserialize,
    specta::Type,
    JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum PixelEncoding {
    /// Uncompressed.
    Raw,
    /// LZ4 per frame.
    Lz4,
    /// XOR against the last keyframe, then LZ4 (default).
    #[default]
    DeltaLz4,
}

/// The uncompressed 12-byte sub-header.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PixelsSubHeader {
    /// First PixelTable index covered.
    pub first_pixel: u32,
    /// Pixels in the frame (after decimation).
    pub count: u32,
    /// Format.
    pub format: PixelFormat,
    /// Tap.
    pub tap: PixelTap,
    /// Decimation factor (every n-th pixel, ≥ 1).
    pub decimate: u16,
}

impl PixelsSubHeader {
    /// Encode.
    #[must_use]
    pub fn encode(&self) -> [u8; SUB_HEADER_LEN] {
        let mut b = [0u8; SUB_HEADER_LEN];
        b[0..4].copy_from_slice(&self.first_pixel.to_le_bytes());
        b[4..8].copy_from_slice(&self.count.to_le_bytes());
        b[8] = self.format as u8;
        b[9] = self.tap as u8;
        b[10..12].copy_from_slice(&self.decimate.to_le_bytes());
        b
    }

    /// Decode from the start of a payload.
    ///
    /// # Errors
    /// [`Lxb1Error::Payload`] if short or with unknown format / tap bytes.
    pub fn decode(payload: &[u8]) -> Result<Self, Lxb1Error> {
        let Some(b) = payload.get(..SUB_HEADER_LEN) else {
            return Err(Lxb1Error::Payload("pixels sub-header truncated"));
        };
        Ok(Self {
            first_pixel: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            count: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            format: PixelFormat::from_u8(b[8]).ok_or(Lxb1Error::Payload("unknown pixel format"))?,
            tap: PixelTap::from_u8(b[9]).ok_or(Lxb1Error::Payload("unknown pixel tap"))?,
            decimate: u16::from_le_bytes([b[10], b[11]]),
        })
    }

    /// Bytes of pixel data this header describes.
    #[must_use]
    pub fn data_len(&self) -> usize {
        usize::try_from(self.count)
            .unwrap_or(usize::MAX)
            .saturating_mul(self.format.bytes_per_pixel())
    }

    fn layout(&self) -> (u32, u32, PixelFormat) {
        (self.first_pixel, self.count, self.format)
    }
}

/// Resolution of the linear → sRGB lookup table.
const SRGB_LUT_LEN: usize = 4096;

fn srgb_lut() -> &'static [u8; SRGB_LUT_LEN] {
    static LUT: OnceLock<[u8; SRGB_LUT_LEN]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut lut = [0u8; SRGB_LUT_LEN];
        #[allow(clippy::cast_precision_loss)] // indices < 4096 are exact in f32
        let scale = (SRGB_LUT_LEN - 1) as f32;
        for (i, v) in lut.iter_mut().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let x = i as f32 / scale;
            let s = if x <= 0.003_130_8 {
                12.92 * x
            } else {
                1.055 * x.powf(1.0 / 2.4) - 0.055
            };
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped
            {
                *v = (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
        }
        lut
    })
}

/// Linear `v` (clipped to `[0, 1]`, non-finite → 0) to 8-bit sRGB through a 4096-entry LUT.
#[must_use]
pub fn linear_to_srgb8(v: f32) -> u8 {
    let v = if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // in [0, 4095]
    let i = (v * (SRGB_LUT_LEN - 1) as f32 + 0.5) as usize;
    srgb_lut()[i.min(SRGB_LUT_LEN - 1)]
}

/// [`linear_to_srgb8`] as thresholds, for encoders that cannot share its lookup table bit
/// for bit (the GPU-packed master preview): `t[k]` (`1 ≤ k ≤ 255`) is the smallest `f32` in
/// `[0, 1]` whose code is at least `k`; `t[0]` is 0. [`linear_to_srgb8`] is monotone in `v`
/// (a monotone index into a non-decreasing table), so for finite `v` its code is the largest
/// `k` with `t[k] ≤ v` (0 when `v < t[1]`), and 0 for non-finite `v`
/// ([`srgb8_by_thresholds`]). Comparisons are exact on every device, unlike the table's
/// `v · 4095 + 0.5`, which a GPU compiler may fuse into one rounding.
#[must_use]
pub fn srgb8_thresholds() -> &'static [f32; 256] {
    static T: OnceLock<[f32; 256]> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0.0f32; 256];
        let one = 1.0f32.to_bits();
        for (k, slot) in t.iter_mut().enumerate().skip(1) {
            // Non-negative floats order like their bits: bisect the bit patterns of [0, 1].
            let (mut lo, mut hi) = (0u32, one);
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if usize::from(linear_to_srgb8(f32::from_bits(mid))) >= k {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            *slot = f32::from_bits(lo);
        }
        t
    })
}

/// [`linear_to_srgb8`] through [`srgb8_thresholds`]: the formulation the GPU preview packer
/// evaluates (8 exact comparisons). Equal to [`linear_to_srgb8`] for every `f32`.
#[must_use]
pub fn srgb8_by_thresholds(v: f32) -> u8 {
    if !v.is_finite() {
        return 0;
    }
    let t = srgb8_thresholds();
    let mut c = 0usize;
    let mut bit = 128usize;
    // c + bit ≤ 128 + 64 + … + 1 = 255 at every step.
    while bit > 0 {
        if t[c + bit] <= v {
            c += bit;
        }
        bit >>= 1;
    }
    u8::try_from(c).unwrap_or(u8::MAX)
}

/// IEEE 754 binary16 bits of `v` (round to nearest even; NaN stays NaN, overflow → ∞).
#[must_use]
pub fn f32_to_f16_bits(v: f32) -> u16 {
    let x = v.to_bits();
    let sign = ((x >> 16) & 0x8000) as u16;
    let exp = ((x >> 23) & 0xff) as i32;
    let man = x & 0x007f_ffff;
    if exp == 0xff {
        // Inf / NaN (keep a quiet NaN bit).
        return sign | 0x7c00 | if man == 0 { 0 } else { 0x0200 };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        // Subnormal: shift in the implicit bit, round to nearest even.
        let m = man | 0x0080_0000;
        let shift = (14 - e) as u32;
        let half = 1u32 << (shift - 1);
        let rem = m & ((1u32 << shift) - 1);
        let mut h = m >> shift;
        if rem > half || (rem == half && h & 1 == 1) {
            h += 1;
        }
        return sign | h as u16;
    }
    let mut h = ((e as u32) << 10) | (man >> 13);
    let rem = man & 0x1fff;
    if rem > 0x1000 || (rem == 0x1000 && h & 1 == 1) {
        h += 1; // may carry into the exponent, which is the correct rounding (up to ∞)
    }
    sign | h as u16
}

/// `f32` value of IEEE 754 binary16 bits.
#[must_use]
pub fn f16_bits_to_f32(h: u16) -> f32 {
    let sign = u32::from(h & 0x8000) << 16;
    let exp = u32::from((h >> 10) & 0x1f);
    let man = u32::from(h & 0x03ff);
    let bits = match (exp, man) {
        (0, 0) => sign,
        (0, m) => {
            // Subnormal: normalise.
            let mut e = 113u32; // 127 - 15 + 1
            let mut m = m;
            while m & 0x0400 == 0 {
                m <<= 1;
                e -= 1;
            }
            sign | (e << 23) | ((m & 0x03ff) << 13)
        }
        (0x1f, m) => sign | 0x7f80_0000 | (m << 13),
        (e, m) => sign | ((e + 112) << 23) | (m << 13),
    };
    f32::from_bits(bits)
}

/// The sub-header [`convert`] produces for `len` input pixels, `[first_pixel, end_pixel)`,
/// `decimate`, `format` and `tap`, without converting: the layout an encoder that packs
/// elsewhere (the GPU-packed master preview) must produce to be interchangeable with it.
#[must_use]
pub fn convert_layout(
    len: u32,
    first_pixel: u32,
    end_pixel: u32,
    decimate: u16,
    format: PixelFormat,
    tap: PixelTap,
) -> PixelsSubHeader {
    let decimate = decimate.max(1);
    let start = first_pixel.min(len);
    let end = end_pixel.min(len).max(start);
    PixelsSubHeader {
        first_pixel: start,
        count: (end - start).div_ceil(u32::from(decimate)),
        format,
        tap,
        decimate,
    }
}

/// Convert linear RGBW pixels (`[r, g, b, w]`, PixelTable order) to `format`, taking every
/// `decimate`-th pixel of `range` (clamped to the input). Clears and fills `out`; returns the
/// sub-header describing it.
pub fn convert(
    rgbw: &[[f32; 4]],
    first_pixel: u32,
    end_pixel: u32,
    decimate: u16,
    format: PixelFormat,
    tap: PixelTap,
    out: &mut Vec<u8>,
) -> PixelsSubHeader {
    out.clear();
    let decimate = decimate.max(1);
    let len = rgbw.len();
    let start = usize::try_from(first_pixel).unwrap_or(usize::MAX).min(len);
    let end = usize::try_from(end_pixel)
        .unwrap_or(usize::MAX)
        .min(len)
        .max(start);
    let step = usize::from(decimate);
    let count = (end - start).div_ceil(step);
    out.reserve(count * format.bytes_per_pixel());
    for p in rgbw[start..end].iter().step_by(step) {
        let [r, g, b, w] = *p;
        match format {
            PixelFormat::Rgb8 => {
                out.extend_from_slice(&[
                    linear_to_srgb8(r + w),
                    linear_to_srgb8(g + w),
                    linear_to_srgb8(b + w),
                ]);
            }
            PixelFormat::Rgbw8 => out.extend_from_slice(&[
                linear_to_srgb8(r),
                linear_to_srgb8(g),
                linear_to_srgb8(b),
                linear_to_srgb8(w),
            ]),
            PixelFormat::Rgb565 => {
                let (r, g, b) = (
                    u16::from(linear_to_srgb8(r + w)),
                    u16::from(linear_to_srgb8(g + w)),
                    u16::from(linear_to_srgb8(b + w)),
                );
                let v = ((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3);
                out.extend_from_slice(&v.to_le_bytes());
            }
            PixelFormat::Rgb16f => {
                for c in [r + w, g + w, b + w] {
                    out.extend_from_slice(&f32_to_f16_bits(c).to_le_bytes());
                }
            }
        }
    }
    PixelsSubHeader {
        first_pixel: u32::try_from(start).unwrap_or(u32::MAX),
        count: u32::try_from(count).unwrap_or(u32::MAX),
        format,
        tap,
        decimate,
    }
}

/// Encoder configuration of one pixels stream.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PixelEncoderConfig {
    /// Stream id.
    pub stream_id: u16,
    /// Encoding.
    pub encoding: PixelEncoding,
    /// Keyframe period for `delta_lz4`.
    pub keyframe_interval_ns: u64,
    /// Chunk size (≤ 1 MiB).
    pub max_chunk: usize,
}

impl PixelEncoderConfig {
    /// Defaults for `stream_id` / `encoding` (2 s keyframes, 1 MiB chunks).
    #[must_use]
    pub const fn new(stream_id: u16, encoding: PixelEncoding) -> Self {
        Self {
            stream_id,
            encoding,
            keyframe_interval_ns: KEYFRAME_INTERVAL_NS,
            max_chunk: MAX_CHUNK,
        }
    }
}

/// What [`PixelEncoder::encode`] produced.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct EncodedFrame {
    /// Sequence number used.
    pub seq: u32,
    /// Keyframe.
    pub keyframe: bool,
    /// Messages appended.
    pub messages: usize,
    /// Total bytes appended (headers included).
    pub bytes: usize,
}

/// Stateful encoder of one pixels stream (keyframe buffer, sequence numbers, scratch
/// buffers reused across frames).
#[derive(Debug)]
pub struct PixelEncoder {
    cfg: PixelEncoderConfig,
    seq: u32,
    key: Vec<u8>,
    key_layout: Option<(u32, u32, PixelFormat)>,
    key_epoch: u64,
    last_key_ns: u64,
    force: bool,
    xor: Vec<u8>,
    payload: Vec<u8>,
}

impl PixelEncoder {
    /// New encoder; the first frame is a keyframe.
    #[must_use]
    pub fn new(cfg: PixelEncoderConfig) -> Self {
        Self {
            cfg,
            seq: 0,
            key: Vec::new(),
            key_layout: None,
            key_epoch: 0,
            last_key_ns: 0,
            force: true,
            xor: Vec::new(),
            payload: Vec::new(),
        }
    }

    /// Configuration.
    #[must_use]
    pub const fn config(&self) -> &PixelEncoderConfig {
        &self.cfg
    }

    /// Change the encoding (forces a keyframe).
    pub fn set_encoding(&mut self, encoding: PixelEncoding) {
        self.cfg.encoding = encoding;
        self.force = true;
    }

    /// The next frame is a keyframe (`stream.update {force_keyframe: true}`).
    pub fn force_keyframe(&mut self) {
        self.force = true;
    }

    /// Next sequence number to be used.
    #[must_use]
    pub const fn next_seq(&self) -> u32 {
        self.seq
    }

    /// Encode one frame of `pixels` (exactly `sub.data_len()` bytes) and append its messages.
    ///
    /// # Errors
    /// [`Lxb1Error::Payload`] if `pixels` does not match `sub`; [`Lxb1Error::FrameTooLarge`]
    /// if the frame needs more than 64 chunks.
    pub fn encode(
        &mut self,
        sub: &PixelsSubHeader,
        pixels: &[u8],
        epoch: u64,
        frame_time_ns: u64,
        frozen: bool,
        out: &mut Vec<Arc<[u8]>>,
    ) -> Result<EncodedFrame, Lxb1Error> {
        if pixels.len() != sub.data_len() {
            return Err(Lxb1Error::Payload(
                "pixel data does not match the sub-header",
            ));
        }
        let delta_stream = self.cfg.encoding == PixelEncoding::DeltaLz4;
        let keyframe = !delta_stream
            || self.force
            || self.key_layout != Some(sub.layout())
            || self.key_epoch != epoch
            || frame_time_ns.saturating_sub(self.last_key_ns) >= self.cfg.keyframe_interval_ns
            || frame_time_ns < self.last_key_ns;
        let mut flags = FrameFlags(0);
        if keyframe {
            flags = flags.with(FrameFlags::KEYFRAME);
        }
        if frozen {
            flags = flags.with(FrameFlags::FROZEN);
        }
        self.payload.clear();
        self.payload.extend_from_slice(&sub.encode());
        match self.cfg.encoding {
            PixelEncoding::Raw => self.payload.extend_from_slice(pixels),
            PixelEncoding::Lz4 => {
                flags = flags.with(FrameFlags::LZ4);
                compress_append(pixels, &mut self.payload)?;
            }
            PixelEncoding::DeltaLz4 => {
                flags = flags.with(FrameFlags::LZ4);
                if keyframe {
                    compress_append(pixels, &mut self.payload)?;
                } else {
                    flags = flags.with(FrameFlags::DELTA);
                    self.xor.clear();
                    self.xor
                        .extend(pixels.iter().zip(&self.key).map(|(a, b)| a ^ b));
                    compress_append(&self.xor, &mut self.payload)?;
                }
            }
        }
        if keyframe && delta_stream {
            self.key.clear();
            self.key.extend_from_slice(pixels);
            self.key_layout = Some(sub.layout());
            self.key_epoch = epoch;
            self.last_key_ns = frame_time_ns;
            self.force = false;
        }
        let seq = self.seq;
        self.seq = self.seq.wrapping_add(1);
        let before = out.len();
        let meta = FrameMeta {
            kind: StreamKind::Pixels,
            flags,
            stream_id: self.cfg.stream_id,
            seq,
            // Low 32 bits by definition of the header field.
            #[allow(clippy::cast_possible_truncation)]
            epoch_lo: epoch as u32,
            frame_time_ns,
        };
        split(&meta, &self.payload, self.cfg.max_chunk, out)?;
        Ok(EncodedFrame {
            seq,
            keyframe,
            messages: out.len() - before,
            bytes: out[before..].iter().map(|m| m.len()).sum(),
        })
    }
}

fn compress_append(input: &[u8], out: &mut Vec<u8>) -> Result<(), Lxb1Error> {
    let at = out.len();
    out.resize(
        at + lz4_flex::block::get_maximum_output_size(input.len()),
        0,
    );
    let n = lz4_flex::block::compress_into(input, &mut out[at..])
        .map_err(|_| Lxb1Error::Payload("lz4 compression failed"))?;
    out.truncate(at + n);
    Ok(())
}

/// Why a pixels frame could not be decoded.
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PixelDecodeError {
    /// Malformed payload.
    #[error(transparent)]
    Frame(#[from] Lxb1Error),
    /// A delta frame arrived without a matching keyframe (ask for one with
    /// `stream.update {force_keyframe}`).
    #[error("delta frame without a matching keyframe")]
    NeedKeyframe,
    /// LZ4 data is corrupt or decompresses to the wrong size.
    #[error("lz4 data is corrupt or has the wrong size")]
    Lz4,
}

/// A decoded pixels frame.
#[derive(Debug, PartialEq, Eq)]
pub struct DecodedPixels<'a> {
    /// Sub-header.
    pub sub: PixelsSubHeader,
    /// Keyframe flag of the frame.
    pub keyframe: bool,
    /// Frozen / blackout indicator.
    pub frozen: bool,
    /// `count × bytes_per_pixel` bytes.
    pub data: &'a [u8],
}

/// Stateful decoder of one pixels stream (the Rust counterpart of the Studio decoder; used by
/// tests, fixtures and command-line tools).
#[derive(Debug, Default)]
pub struct PixelDecoder {
    key: Vec<u8>,
    key_layout: Option<(u32, u32, PixelFormat)>,
    out: Vec<u8>,
}

impl PixelDecoder {
    /// New decoder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Decode one reassembled frame.
    ///
    /// # Errors
    /// [`PixelDecodeError`].
    pub fn decode<'a>(
        &'a mut self,
        header: &Lxb1Header,
        payload: &[u8],
    ) -> Result<DecodedPixels<'a>, PixelDecodeError> {
        let sub = PixelsSubHeader::decode(payload)?;
        let body = &payload[SUB_HEADER_LEN..];
        let n = sub.data_len();
        let flags = header.flags;
        let delta = flags.has(FrameFlags::DELTA);
        if delta && self.key_layout != Some(sub.layout()) {
            return Err(PixelDecodeError::NeedKeyframe);
        }
        self.out.clear();
        if flags.has(FrameFlags::LZ4) {
            self.out.resize(n, 0);
            let got = lz4_flex::block::decompress_into(body, &mut self.out)
                .map_err(|_| PixelDecodeError::Lz4)?;
            if got != n {
                return Err(PixelDecodeError::Lz4);
            }
        } else {
            if body.len() != n {
                return Err(Lxb1Error::Payload("raw pixel data has the wrong size").into());
            }
            self.out.extend_from_slice(body);
        }
        if delta {
            for (o, k) in self.out.iter_mut().zip(&self.key) {
                *o ^= k;
            }
        }
        let keyframe = flags.has(FrameFlags::KEYFRAME);
        if keyframe {
            self.key.clear();
            self.key.extend_from_slice(&self.out);
            self.key_layout = Some(sub.layout());
        }
        Ok(DecodedPixels {
            sub,
            keyframe,
            frozen: flags.has(FrameFlags::FROZEN),
            data: &self.out,
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use proptest::prelude::*;

    use super::super::frame::Reassembler;
    use super::*;

    fn gradient(n: usize, t: u32) -> Vec<[f32; 4]> {
        (0..n)
            .map(|i| {
                #[allow(clippy::cast_precision_loss)]
                let x = ((i as u32 + t) % 97) as f32 / 96.0;
                [x, 1.0 - x, (x * 0.5).min(1.0), 0.0]
            })
            .collect()
    }

    fn roundtrip(encoding: PixelEncoding, format: PixelFormat, n: usize, chunk: usize) {
        let mut enc = PixelEncoder::new(PixelEncoderConfig {
            max_chunk: chunk,
            keyframe_interval_ns: 100,
            ..PixelEncoderConfig::new(3, encoding)
        });
        let mut dec = PixelDecoder::new();
        let mut re = Reassembler::new();
        let mut buf = Vec::new();
        for t in 0..20u32 {
            let px = gradient(n, t);
            let n32 = u32::try_from(n).unwrap();
            let sub = convert(&px, 0, n32, 1, format, PixelTap::Master, &mut buf);
            let mut msgs = Vec::new();
            let info = enc
                .encode(&sub, &buf, 7, u64::from(t) * 33, false, &mut msgs)
                .unwrap();
            assert_eq!(info.messages, msgs.len());
            let mut got = None;
            for m in &msgs {
                if let Some(f) = re.push(m).unwrap() {
                    let d = dec.decode(&f.header, f.payload).unwrap();
                    assert_eq!(d.keyframe, info.keyframe);
                    got = Some(d.data.to_vec());
                }
            }
            assert_eq!(got.unwrap(), buf, "frame {t}");
        }
    }

    #[test]
    fn roundtrips_all_encodings_and_formats() {
        for e in [
            PixelEncoding::Raw,
            PixelEncoding::Lz4,
            PixelEncoding::DeltaLz4,
        ] {
            for f in [
                PixelFormat::Rgb8,
                PixelFormat::Rgb565,
                PixelFormat::Rgbw8,
                PixelFormat::Rgb16f,
            ] {
                roundtrip(e, f, 1000, MAX_CHUNK);
                roundtrip(e, f, 3000, 4096);
            }
        }
    }

    #[test]
    fn keyframe_policy() {
        let mut enc = PixelEncoder::new(PixelEncoderConfig::new(1, PixelEncoding::DeltaLz4));
        let sub = PixelsSubHeader {
            first_pixel: 0,
            count: 2,
            format: PixelFormat::Rgb8,
            tap: PixelTap::Master,
            decimate: 1,
        };
        let px = [1u8, 2, 3, 4, 5, 6];
        let mut out = Vec::new();
        let mut key = |enc: &mut PixelEncoder, epoch, t| {
            enc.encode(&sub, &px, epoch, t, false, &mut out)
                .unwrap()
                .keyframe
        };
        assert!(key(&mut enc, 1, 0), "first frame");
        assert!(!key(&mut enc, 1, 10));
        assert!(key(&mut enc, 2, 20), "epoch change");
        assert!(!key(&mut enc, 2, 30));
        enc.force_keyframe();
        assert!(key(&mut enc, 2, 40), "forced");
        assert!(!key(&mut enc, 2, 50));
        assert!(key(&mut enc, 2, 40 + KEYFRAME_INTERVAL_NS), "2 s period");
        let mut raw = PixelEncoder::new(PixelEncoderConfig::new(1, PixelEncoding::Lz4));
        assert!(
            key(&mut raw, 1, 0) && key(&mut raw, 1, 1),
            "lz4 frames are keyframes"
        );
    }

    #[test]
    fn delta_without_key_is_refused() {
        let mut enc = PixelEncoder::new(PixelEncoderConfig::new(1, PixelEncoding::DeltaLz4));
        let sub = PixelsSubHeader {
            first_pixel: 0,
            count: 1,
            format: PixelFormat::Rgb8,
            tap: PixelTap::Master,
            decimate: 1,
        };
        let mut out = Vec::new();
        enc.encode(&sub, &[1, 2, 3], 1, 0, false, &mut out).unwrap();
        enc.encode(&sub, &[1, 2, 4], 1, 1, false, &mut out).unwrap();
        let mut dec = PixelDecoder::new();
        let h = Lxb1Header::decode(&out[1]).unwrap();
        assert_eq!(
            dec.decode(&h, &out[1][32..]),
            Err(PixelDecodeError::NeedKeyframe)
        );
    }

    #[test]
    fn convert_decimates_and_clamps_the_range() {
        let px = gradient(10, 0);
        let mut out = Vec::new();
        let sub = convert(&px, 2, 100, 3, PixelFormat::Rgbw8, PixelTap::Wire, &mut out);
        assert_eq!(sub.first_pixel, 2);
        assert_eq!(sub.count, 3); // 2, 5, 8
        assert_eq!(out.len(), 12);
        assert_eq!(out[4], linear_to_srgb8(px[5][0]));
        let sub = convert(&px, 50, 60, 1, PixelFormat::Rgb8, PixelTap::Wire, &mut out);
        assert_eq!((sub.first_pixel, sub.count), (10, 0));
    }

    #[test]
    fn convert_layout_matches_convert() {
        let px = gradient(37, 3);
        let mut out = Vec::new();
        for (a, b) in [(0, 37), (5, 30), (30, 5), (40, 50), (0, u32::MAX), (36, 37)] {
            for d in [0u16, 1, 2, 3, 7, 64] {
                for f in [PixelFormat::Rgb8, PixelFormat::Rgb565] {
                    let sub = convert(&px, a, b, d, f, PixelTap::Master, &mut out);
                    assert_eq!(convert_layout(37, a, b, d, f, PixelTap::Master), sub);
                    assert_eq!(out.len(), sub.data_len());
                }
            }
        }
    }

    #[test]
    fn srgb_thresholds_reproduce_the_table() {
        // The table is non-decreasing, so the code is monotone in `v`.
        let lut = srgb_lut();
        assert!(lut.windows(2).all(|w| w[0] <= w[1]));
        let t = srgb8_thresholds();
        assert_eq!(t[0], 0.0);
        for (k, &tk) in t.iter().enumerate().skip(1) {
            // t[k] is the first float with code ≥ k: it has it, its predecessor does not.
            assert!(usize::from(linear_to_srgb8(tk)) >= k, "t[{k}]");
            let below = f32::from_bits(tk.to_bits() - 1);
            assert!(usize::from(linear_to_srgb8(below)) < k, "below t[{k}]");
        }
        // Spot checks over and around [0, 1], and non-finite / out-of-range values.
        let mut v = -0.25f32;
        while v < 1.25 {
            assert_eq!(srgb8_by_thresholds(v), linear_to_srgb8(v), "{v}");
            v += 1.0 / 65_537.0;
        }
        for &k in t {
            for b in [k.to_bits().saturating_sub(1), k.to_bits(), k.to_bits() + 1] {
                let x = f32::from_bits(b);
                assert_eq!(srgb8_by_thresholds(x), linear_to_srgb8(x), "{x}");
            }
        }
        for x in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -0.0,
            0.0,
            1.0,
            2.0,
            f32::MAX,
            f32::MIN,
        ] {
            assert_eq!(srgb8_by_thresholds(x), linear_to_srgb8(x), "{x}");
        }
    }

    #[test]
    fn srgb_endpoints() {
        assert_eq!(linear_to_srgb8(0.0), 0);
        assert_eq!(linear_to_srgb8(1.0), 255);
        assert_eq!(linear_to_srgb8(2.0), 255);
        assert_eq!(linear_to_srgb8(f32::NAN), 0);
        // 18 % grey is about 118 in sRGB.
        assert!((117..=119).contains(&linear_to_srgb8(0.18)));
    }

    #[test]
    fn half_float_known_values() {
        assert_eq!(f32_to_f16_bits(0.0), 0x0000);
        assert_eq!(f32_to_f16_bits(-0.0), 0x8000);
        assert_eq!(f32_to_f16_bits(1.0), 0x3c00);
        assert_eq!(f32_to_f16_bits(-2.0), 0xc000);
        assert_eq!(f32_to_f16_bits(65504.0), 0x7bff);
        assert_eq!(f32_to_f16_bits(65520.0), 0x7c00); // rounds to infinity
        assert_eq!(f32_to_f16_bits(f32::INFINITY), 0x7c00);
        assert_eq!(f32_to_f16_bits(5.960_464_5e-8), 0x0001); // smallest subnormal
        assert!(f16_bits_to_f32(f32_to_f16_bits(f32::NAN)).is_nan());
        assert_eq!(f16_bits_to_f32(0x3555), 0.333_251_95);
    }

    proptest! {
        #[test]
        fn half_float_roundtrip_is_exact_on_halves(h in 0u16..0x7c00) {
            let f = f16_bits_to_f32(h);
            prop_assert_eq!(f32_to_f16_bits(f), h);
            prop_assert_eq!(f32_to_f16_bits(-f), h | 0x8000);
        }

        #[test]
        fn half_float_error_is_bounded(v in -60000.0f32..60000.0) {
            let back = f16_bits_to_f32(f32_to_f16_bits(v));
            // binary16 has an 11-bit significand: relative error ≤ 2^-11 (normal range).
            prop_assert!((back - v).abs() <= v.abs() * 4.9e-4 + 6.0e-8);
        }

        #[test]
        fn delta_stream_roundtrips(frames in proptest::collection::vec(
            proptest::collection::vec(any::<u8>(), 30), 1..12)) {
            let mut enc = PixelEncoder::new(PixelEncoderConfig {
                keyframe_interval_ns: 3,
                ..PixelEncoderConfig::new(9, PixelEncoding::DeltaLz4)
            });
            let mut dec = PixelDecoder::new();
            let sub = PixelsSubHeader {
                first_pixel: 0, count: 10, format: PixelFormat::Rgb8,
                tap: PixelTap::Master, decimate: 1,
            };
            for (t, f) in frames.iter().enumerate() {
                let mut out = Vec::new();
                enc.encode(&sub, f, 1, t as u64, false, &mut out).unwrap();
                prop_assert_eq!(out.len(), 1);
                let h = Lxb1Header::decode(&out[0]).unwrap();
                let d = dec.decode(&h, &out[0][32..]).unwrap();
                prop_assert_eq!(d.data, &f[..]);
            }
        }
    }
}
