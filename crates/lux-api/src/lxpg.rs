//! `LXPG` pixel-geometry blobs (07 §5.3, R2): the preview's pixel positions, fetched once per
//! geometry version via `GET /api/v1/stage/pixel-geometry` / `stage.pixel_geometry`.
//!
//! Layout (little-endian):
//!
//! | Offset | Content |
//! |---|---|
//! | 0 | magic `LXPG`, u16 version = 1, u16 flags ([`LxpgFields`] present) |
//! | 8 | u64 topo_version, u64 geom_version, u32 len, u32 emitter_count |
//! | 32 | `f32[len×3]` positions (metres, world) if `POS` |
//! | … | `f32[len×3]` prop-local positions if `POS_LOCAL` |
//! | … | `u32[len]` emitter index if `EMITTER` |
//! | … | `u8[len]` pixel flags if `FLAGS` (zero-padded to 4 bytes when a later per-pixel section follows) |
//! | … | `u32[len]` prop-local wire node if `NODE` |
//! | … | `u32[len×2]` native buffer cell if `NATIVE_XY` |
//! | … | `f32[len×2]` uv of one canvas if `UV` (NaN = not a member, or an invalid projection) |
//! | … | emitter table, always: `emitter_count × {u32 first, u32 len, f32 bulb_m, u32 color_rgb, u32 kind}` |
//!
//! The section order for `POS_LOCAL` (not fixed by 07) is: after world positions. `NODE`,
//! `NATIVE_XY` and `UV` are the M1c additions (`docs/dev/M1c-frontend.md` §5 B2); `UV` needs
//! the `canvas` request parameter. In the emitter table `bulb_m` is the emitter's bulb size
//! and `color_rgb` its design colour (`0xRRGGBB`).

use crate::stream::Lxb1Error;

/// Magic.
pub const MAGIC: [u8; 4] = *b"LXPG";
/// Format version.
pub const VERSION: u16 = 1;
/// Header length.
pub const HEADER_LEN: usize = 32;
/// Bytes per emitter-table entry.
pub const EMITTER_ENTRY_LEN: usize = 20;

/// Which per-pixel sections a blob carries (the header's `flags`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct LxpgFields(pub u16);

impl LxpgFields {
    /// World positions.
    pub const POS: u16 = 1 << 0;
    /// Emitter index per pixel.
    pub const EMITTER: u16 = 1 << 1;
    /// Pixel flags.
    pub const FLAGS: u16 = 1 << 2;
    /// Prop-local positions.
    pub const POS_LOCAL: u16 = 1 << 3;
    /// Prop-local wire node index per pixel.
    pub const NODE: u16 = 1 << 4;
    /// Native buffer cell per pixel.
    pub const NATIVE_XY: u16 = 1 << 5;
    /// Canvas uv per pixel (needs the `canvas` parameter).
    pub const UV: u16 = 1 << 6;
    /// Sections after the flags (which are padded to 4 bytes when one follows).
    const LATER: u16 = Self::NODE | Self::NATIVE_XY | Self::UV;

    /// Parse the `fields` query (`pos,emitter,flags,pos_local,node,native_xy,uv`); `None` or
    /// empty means
    /// `pos,emitter,flags`.
    ///
    /// # Errors
    /// The unknown field name.
    pub fn parse(s: Option<&str>) -> Result<Self, String> {
        let Some(s) = s.filter(|s| !s.trim().is_empty()) else {
            return Ok(Self(Self::POS | Self::EMITTER | Self::FLAGS));
        };
        let mut bits = 0;
        for f in s.split(',').map(str::trim) {
            bits |= match f {
                "pos" => Self::POS,
                "emitter" => Self::EMITTER,
                "flags" => Self::FLAGS,
                "pos_local" => Self::POS_LOCAL,
                "node" => Self::NODE,
                "native_xy" => Self::NATIVE_XY,
                "uv" => Self::UV,
                other => return Err(other.to_owned()),
            };
        }
        Ok(Self(bits))
    }

    /// `true` if `bit` is set.
    #[must_use]
    pub const fn has(self, bit: u16) -> bool {
        self.0 & bit != 0
    }
}

/// One emitter (prop light run) in the table.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct EmitterEntry {
    /// First pixel.
    pub first: u32,
    /// Pixel count.
    pub len: u32,
    /// Bulb size, metres.
    pub bulb_m: f32,
    /// Display colour `0xRRGGBB`.
    pub color_rgb: u32,
    /// Emitter kind (03).
    pub kind: u32,
}

/// Decoded / to-be-encoded pixel geometry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PixelGeometry {
    /// Topology version.
    pub topo_version: u64,
    /// Geometry version.
    pub geom_version: u64,
    /// World positions (`len` entries).
    pub pos: Vec<[f32; 3]>,
    /// Prop-local positions (`len` entries, or empty).
    pub pos_local: Vec<[f32; 3]>,
    /// Emitter index per pixel (`len` entries, or empty).
    pub emitter: Vec<u32>,
    /// Pixel flags (`len` entries, or empty).
    pub flags: Vec<u8>,
    /// Prop-local wire node per pixel (`len` entries, or empty).
    pub node: Vec<u32>,
    /// Native buffer cell per pixel (`len` entries, or empty).
    pub native_xy: Vec<[u32; 2]>,
    /// Canvas uv per pixel (`len` entries, or empty; NaN = not a member).
    pub uv: Vec<[f32; 2]>,
    /// Emitter table.
    pub emitters: Vec<EmitterEntry>,
}

impl PixelGeometry {
    /// Pixel count.
    #[must_use]
    pub fn len(&self) -> usize {
        self.pos.len()
    }

    /// `true` with no pixels.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pos.is_empty()
    }

    /// Encode the requested sections. Sections that are requested but empty in `self` (for
    /// example flags of a stage without flags) are written as zeros, so the blob always
    /// matches its header.
    #[must_use]
    pub fn encode(&self, fields: LxpgFields) -> Vec<u8> {
        let n = self.len();
        let mut out = Vec::with_capacity(HEADER_LEN + n * 29 + self.emitters.len() * 20);
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&fields.0.to_le_bytes());
        out.extend_from_slice(&self.topo_version.to_le_bytes());
        out.extend_from_slice(&self.geom_version.to_le_bytes());
        out.extend_from_slice(&u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes());
        out.extend_from_slice(
            &u32::try_from(self.emitters.len())
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        let vec3 = |out: &mut Vec<u8>, v: &[[f32; 3]]| {
            for i in 0..n {
                let p = v.get(i).copied().unwrap_or_default();
                for c in p {
                    out.extend_from_slice(&c.to_le_bytes());
                }
            }
        };
        if fields.has(LxpgFields::POS) {
            vec3(&mut out, &self.pos);
        }
        if fields.has(LxpgFields::POS_LOCAL) {
            vec3(&mut out, &self.pos_local);
        }
        if fields.has(LxpgFields::EMITTER) {
            for i in 0..n {
                out.extend_from_slice(&self.emitter.get(i).copied().unwrap_or(0).to_le_bytes());
            }
        }
        if fields.has(LxpgFields::FLAGS) {
            out.extend((0..n).map(|i| self.flags.get(i).copied().unwrap_or(0)));
            if fields.0 & LxpgFields::LATER != 0 {
                out.resize(out.len().next_multiple_of(4), 0);
            }
        }
        if fields.has(LxpgFields::NODE) {
            for i in 0..n {
                out.extend_from_slice(&self.node.get(i).copied().unwrap_or(0).to_le_bytes());
            }
        }
        if fields.has(LxpgFields::NATIVE_XY) {
            for i in 0..n {
                for c in self.native_xy.get(i).copied().unwrap_or_default() {
                    out.extend_from_slice(&c.to_le_bytes());
                }
            }
        }
        if fields.has(LxpgFields::UV) {
            for i in 0..n {
                for c in self.uv.get(i).copied().unwrap_or([f32::NAN; 2]) {
                    out.extend_from_slice(&c.to_le_bytes());
                }
            }
        }
        for e in &self.emitters {
            out.extend_from_slice(&e.first.to_le_bytes());
            out.extend_from_slice(&e.len.to_le_bytes());
            out.extend_from_slice(&e.bulb_m.to_le_bytes());
            out.extend_from_slice(&e.color_rgb.to_le_bytes());
            out.extend_from_slice(&e.kind.to_le_bytes());
        }
        out
    }

    /// Decode a blob.
    ///
    /// # Errors
    /// [`Lxb1Error::Short`], [`Lxb1Error::BadMagic`] or [`Lxb1Error::Payload`].
    pub fn decode(b: &[u8]) -> Result<(Self, LxpgFields), Lxb1Error> {
        let h = b.get(..HEADER_LEN).ok_or(Lxb1Error::Short)?;
        if h[0..4] != MAGIC {
            return Err(Lxb1Error::BadMagic);
        }
        let mut r = Reader { b, at: 4 };
        if r.u16()? != VERSION {
            return Err(Lxb1Error::Payload("unsupported LXPG version"));
        }
        let fields = LxpgFields(r.u16()?);
        let topo_version = r.u64()?;
        let geom_version = r.u64()?;
        let n = r.u32()? as usize;
        let ne = r.u32()? as usize;
        let flags_end = n
            .checked_mul(
                12 * usize::from(fields.has(LxpgFields::POS))
                    + 12 * usize::from(fields.has(LxpgFields::POS_LOCAL))
                    + 4 * usize::from(fields.has(LxpgFields::EMITTER))
                    + usize::from(fields.has(LxpgFields::FLAGS)),
            )
            .ok_or(Lxb1Error::Payload("LXPG size overflow"))?;
        let pad = if fields.has(LxpgFields::FLAGS) && fields.0 & LxpgFields::LATER != 0 {
            flags_end.next_multiple_of(4) - flags_end
        } else {
            0
        };
        let need = n
            .checked_mul(
                4 * usize::from(fields.has(LxpgFields::NODE))
                    + 8 * usize::from(fields.has(LxpgFields::NATIVE_XY))
                    + 8 * usize::from(fields.has(LxpgFields::UV)),
            )
            .and_then(|x| x.checked_add(flags_end + pad))
            .and_then(|x| x.checked_add(ne.checked_mul(EMITTER_ENTRY_LEN)?))
            .ok_or(Lxb1Error::Payload("LXPG size overflow"))?;
        if b.len() - HEADER_LEN != need {
            return Err(Lxb1Error::Payload("LXPG length does not match its header"));
        }
        let mut g = Self {
            topo_version,
            geom_version,
            ..Self::default()
        };
        let vec3 = |r: &mut Reader<'_>| -> Result<Vec<[f32; 3]>, Lxb1Error> {
            (0..n).map(|_| Ok([r.f32()?, r.f32()?, r.f32()?])).collect()
        };
        if fields.has(LxpgFields::POS) {
            g.pos = vec3(&mut r)?;
        } else {
            g.pos = vec![[0.0; 3]; n];
        }
        if fields.has(LxpgFields::POS_LOCAL) {
            g.pos_local = vec3(&mut r)?;
        }
        if fields.has(LxpgFields::EMITTER) {
            g.emitter = (0..n).map(|_| r.u32()).collect::<Result<_, _>>()?;
        }
        if fields.has(LxpgFields::FLAGS) {
            g.flags = r.take(n)?.to_vec();
            r.take(pad)?;
        }
        if fields.has(LxpgFields::NODE) {
            g.node = (0..n).map(|_| r.u32()).collect::<Result<_, _>>()?;
        }
        if fields.has(LxpgFields::NATIVE_XY) {
            g.native_xy = (0..n)
                .map(|_| Ok([r.u32()?, r.u32()?]))
                .collect::<Result<_, Lxb1Error>>()?;
        }
        if fields.has(LxpgFields::UV) {
            g.uv = (0..n)
                .map(|_| Ok([r.f32()?, r.f32()?]))
                .collect::<Result<_, Lxb1Error>>()?;
        }
        g.emitters = (0..ne)
            .map(|_| {
                Ok(EmitterEntry {
                    first: r.u32()?,
                    len: r.u32()?,
                    bulb_m: r.f32()?,
                    color_rgb: r.u32()?,
                    kind: r.u32()?,
                })
            })
            .collect::<Result<_, Lxb1Error>>()?;
        Ok((g, fields))
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Lxb1Error> {
        let s = self
            .b
            .get(self.at..self.at + n)
            .ok_or(Lxb1Error::Payload("LXPG truncated"))?;
        self.at += n;
        Ok(s)
    }
    fn arr<const N: usize>(&mut self) -> Result<[u8; N], Lxb1Error> {
        let mut a = [0u8; N];
        a.copy_from_slice(self.take(N)?);
        Ok(a)
    }
    fn u16(&mut self) -> Result<u16, Lxb1Error> {
        Ok(u16::from_le_bytes(self.arr()?))
    }
    fn u32(&mut self) -> Result<u32, Lxb1Error> {
        Ok(u32::from_le_bytes(self.arr()?))
    }
    fn u64(&mut self) -> Result<u64, Lxb1Error> {
        Ok(u64::from_le_bytes(self.arr()?))
    }
    fn f32(&mut self) -> Result<f32, Lxb1Error> {
        Ok(f32::from_le_bytes(self.arr()?))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn sample() -> PixelGeometry {
        PixelGeometry {
            topo_version: 3,
            geom_version: 9,
            pos: vec![[0.0, 1.0, 2.0], [3.0, 4.0, 5.0]],
            pos_local: vec![[0.5; 3], [0.25; 3]],
            emitter: vec![0, 0],
            flags: vec![1, 0],
            node: vec![1, 0],
            native_xy: vec![[1, 0], [0, 0]],
            uv: vec![[0.25, 0.75], [f32::NAN, f32::NAN]],
            emitters: vec![EmitterEntry {
                first: 0,
                len: 2,
                bulb_m: 0.01,
                color_rgb: 0x00FF_8800,
                kind: 1,
            }],
        }
    }

    #[test]
    fn golden_header() {
        let b = sample().encode(LxpgFields::parse(None).unwrap());
        assert_eq!(&b[..8], b"LXPG\x01\x00\x07\x00");
        assert_eq!(&b[8..16], &3u64.to_le_bytes());
        assert_eq!(&b[24..28], &2u32.to_le_bytes());
        assert_eq!(&b[28..32], &1u32.to_le_bytes());
        assert_eq!(b.len(), 32 + 2 * 12 + 2 * 4 + 2 + 20);
        assert_eq!(&b[32..36], &0.0f32.to_le_bytes());
        assert_eq!(&b[36..40], &1.0f32.to_le_bytes());
    }

    #[test]
    fn round_trip_all_field_sets() {
        let g = sample();
        for bits in 0..128 {
            let f = LxpgFields(bits);
            let (d, df) = PixelGeometry::decode(&g.encode(f)).unwrap();
            assert_eq!(df, f);
            assert_eq!(d.emitters, g.emitters);
            if f.has(LxpgFields::POS) {
                assert_eq!(d.pos, g.pos);
            }
            if f.has(LxpgFields::EMITTER) {
                assert_eq!(d.emitter, g.emitter);
            }
            if f.has(LxpgFields::FLAGS) {
                assert_eq!(d.flags, g.flags);
            }
            if f.has(LxpgFields::POS_LOCAL) {
                assert_eq!(d.pos_local, g.pos_local);
            }
            if f.has(LxpgFields::NODE) {
                assert_eq!(d.node, g.node);
            }
            if f.has(LxpgFields::NATIVE_XY) {
                assert_eq!(d.native_xy, g.native_xy);
            }
            if f.has(LxpgFields::UV) {
                assert_eq!(d.uv[0], g.uv[0]);
                assert!(d.uv[1].iter().all(|c| c.is_nan()));
            }
        }
    }

    /// The M1c sections: flags padded to 4 bytes before them, then node, native cell, uv
    /// (the layout `apps/studio/src/viewport/lxpg.ts` parses).
    #[test]
    fn golden_m1c_sections() {
        let f = LxpgFields::parse(Some("flags,node,native_xy,uv")).unwrap();
        assert_eq!(f.0, 4 | 16 | 32 | 64);
        let b = sample().encode(f);
        // flags (2) + pad (2) + node (8) + native (16) + uv (16) + one emitter.
        assert_eq!(b.len(), 32 + 4 + 8 + 16 + 16 + 20);
        assert_eq!(&b[32..36], &[1, 0, 0, 0]);
        assert_eq!(&b[36..40], &1u32.to_le_bytes());
        assert_eq!(&b[44..48], &1u32.to_le_bytes());
        assert_eq!(&b[60..64], &0.25f32.to_le_bytes());
        assert_eq!(&b[64..68], &0.75f32.to_le_bytes());
        // Without a later section the flags are not padded.
        let b = sample().encode(LxpgFields(LxpgFields::FLAGS));
        assert_eq!(b.len(), 32 + 2 + 20);
    }

    #[test]
    fn rejects_bad_blobs() {
        let b = sample().encode(LxpgFields(LxpgFields::POS));
        assert_eq!(PixelGeometry::decode(&b[..10]), Err(Lxb1Error::Short));
        assert!(PixelGeometry::decode(&b[..b.len() - 1]).is_err());
        let mut bad = b.clone();
        bad[0] = b'X';
        assert_eq!(PixelGeometry::decode(&bad), Err(Lxb1Error::BadMagic));
        assert_eq!(LxpgFields::parse(Some("pos,nope")), Err("nope".to_owned()));
        assert_eq!(
            LxpgFields::parse(Some("pos, pos_local")),
            Ok(LxpgFields(LxpgFields::POS | LxpgFields::POS_LOCAL))
        );
    }
}
