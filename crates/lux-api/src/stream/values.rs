//! The `values` stream payload (01 §10.8, kind 4).
//!
//! ```text
//! u32 count, then count × ( u32 slot, f32 v0 )                      scalar slots
//!                         ( u32 slot | 0x8000_0000, f32 × 4 )        vector slots
//! ```
//!
//! Only slots whose value changed since the last frame of the stream are sent; a keyframe with
//! every slot is sent on the first frame, every [`KEYFRAME_INTERVAL_NS`], on an epoch change
//! and on `stream.update {force_keyframe}`.

use std::sync::Arc;

use super::frame::{FrameMeta, split};
use super::pixels::KEYFRAME_INTERVAL_NS;
use super::{FrameFlags, Lxb1Error, MAX_CHUNK, StreamKind};

/// High bit of the slot word marking a 4-component entry.
pub const VECTOR_BIT: u32 = 0x8000_0000;

/// One decoded entry.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum ValueEntry {
    /// Scalar slot.
    Scalar {
        /// Slot.
        slot: u32,
        /// Value.
        value: f32,
    },
    /// Vector slot (colour, vec2..4; unused components are 0).
    Vector {
        /// Slot.
        slot: u32,
        /// Components.
        value: [f32; 4],
    },
}

/// Append one entry's encoding to `out`.
pub fn push_entry(out: &mut Vec<u8>, e: &ValueEntry) {
    match *e {
        ValueEntry::Scalar { slot, value } => {
            out.extend_from_slice(&(slot & !VECTOR_BIT).to_le_bytes());
            out.extend_from_slice(&value.to_le_bytes());
        }
        ValueEntry::Vector { slot, value } => {
            out.extend_from_slice(&(slot | VECTOR_BIT).to_le_bytes());
            for c in value {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
    }
}

/// Decode a whole `values` payload.
///
/// # Errors
/// [`Lxb1Error::Payload`] if truncated or with trailing bytes.
pub fn decode(payload: &[u8]) -> Result<Vec<ValueEntry>, Lxb1Error> {
    let rd = |at: usize| -> Result<[u8; 4], Lxb1Error> {
        payload
            .get(at..at + 4)
            .and_then(|b| b.try_into().ok())
            .ok_or(Lxb1Error::Payload("values payload truncated"))
    };
    let count = u32::from_le_bytes(rd(0)?);
    let mut at = 4;
    let mut out = Vec::with_capacity(usize::try_from(count).unwrap_or(0).min(1 << 16));
    for _ in 0..count {
        let word = u32::from_le_bytes(rd(at)?);
        at += 4;
        if word & VECTOR_BIT == 0 {
            out.push(ValueEntry::Scalar {
                slot: word,
                value: f32::from_le_bytes(rd(at)?),
            });
            at += 4;
        } else {
            let mut value = [0.0; 4];
            for v in &mut value {
                *v = f32::from_le_bytes(rd(at)?);
                at += 4;
            }
            out.push(ValueEntry::Vector {
                slot: word & !VECTOR_BIT,
                value,
            });
        }
    }
    if at != payload.len() {
        return Err(Lxb1Error::Payload("trailing bytes after values entries"));
    }
    Ok(out)
}

/// Stateful encoder of one `values` stream.
#[derive(Debug)]
pub struct ValuesEncoder {
    stream_id: u16,
    seq: u32,
    last: Vec<[f32; 4]>,
    epoch: u64,
    last_key_ns: u64,
    force: bool,
    payload: Vec<u8>,
}

impl ValuesEncoder {
    /// New encoder; the first frame is a keyframe.
    #[must_use]
    pub fn new(stream_id: u16) -> Self {
        Self {
            stream_id,
            seq: 0,
            last: Vec::new(),
            epoch: 0,
            last_key_ns: 0,
            force: true,
            payload: Vec::new(),
        }
    }

    /// The next frame is a keyframe.
    pub fn force_keyframe(&mut self) {
        self.force = true;
    }

    /// Encode the slots of one readback. `widths[i]` is the component count of slot `i`
    /// (1 = scalar entry, 2..=4 = vector entry; 0 = not streamed). Returns `false` (and
    /// appends nothing) if no slot changed and no keyframe is due.
    ///
    /// # Errors
    /// [`Lxb1Error::FrameTooLarge`] for more than 64 MiB of entries.
    pub fn encode(
        &mut self,
        resolved: &[[f32; 4]],
        widths: &[u8],
        epoch: u64,
        frame_time_ns: u64,
        out: &mut Vec<Arc<[u8]>>,
    ) -> Result<bool, Lxb1Error> {
        let keyframe = self.force
            || self.epoch != epoch
            || self.last.len() != resolved.len()
            || frame_time_ns.saturating_sub(self.last_key_ns) >= KEYFRAME_INTERVAL_NS
            || frame_time_ns < self.last_key_ns;
        self.payload.clear();
        self.payload.extend_from_slice(&0u32.to_le_bytes());
        let mut count = 0u32;
        for (i, v) in resolved.iter().enumerate() {
            let width = widths.get(i).copied().unwrap_or(1);
            if width == 0 {
                continue;
            }
            let changed = keyframe
                || self
                    .last
                    .get(i)
                    .is_none_or(|old| old.map(f32::to_bits) != v.map(f32::to_bits));
            if !changed {
                continue;
            }
            let slot = u32::try_from(i).map_err(|_| Lxb1Error::FrameTooLarge)?;
            let entry = if width == 1 {
                ValueEntry::Scalar { slot, value: v[0] }
            } else {
                let mut value = [0.0; 4];
                let n = usize::from(width.min(4));
                value[..n].copy_from_slice(&v[..n]);
                ValueEntry::Vector { slot, value }
            };
            push_entry(&mut self.payload, &entry);
            count += 1;
        }
        self.last.clear();
        self.last.extend_from_slice(resolved);
        if count == 0 && !keyframe {
            return Ok(false);
        }
        self.payload[0..4].copy_from_slice(&count.to_le_bytes());
        if keyframe {
            self.epoch = epoch;
            self.last_key_ns = frame_time_ns;
            self.force = false;
        }
        let meta = FrameMeta {
            kind: StreamKind::Values,
            flags: if keyframe {
                FrameFlags(FrameFlags::KEYFRAME)
            } else {
                FrameFlags(0)
            },
            stream_id: self.stream_id,
            seq: self.seq,
            #[allow(clippy::cast_possible_truncation)] // low 32 bits by definition
            epoch_lo: epoch as u32,
            frame_time_ns,
        };
        self.seq = self.seq.wrapping_add(1);
        split(&meta, &self.payload, MAX_CHUNK, out)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::super::Lxb1Header;
    use super::*;

    #[test]
    fn golden_payload() {
        let mut b = Vec::new();
        b.extend_from_slice(&2u32.to_le_bytes());
        push_entry(
            &mut b,
            &ValueEntry::Scalar {
                slot: 3,
                value: 0.5,
            },
        );
        push_entry(
            &mut b,
            &ValueEntry::Vector {
                slot: 7,
                value: [1.0, 0.25, 0.0, 1.0],
            },
        );
        assert_eq!(
            b,
            [
                2, 0, 0, 0, //
                3, 0, 0, 0, 0, 0, 0, 0x3f, //
                7, 0, 0, 0x80, 0, 0, 0x80, 0x3f, 0, 0, 0x80, 0x3e, 0, 0, 0, 0, 0, 0, 0x80, 0x3f,
            ]
        );
        assert_eq!(decode(&b).unwrap().len(), 2);
        assert!(decode(&b[..b.len() - 1]).is_err());
    }

    #[test]
    fn sends_changes_and_periodic_keyframes() {
        let mut enc = ValuesEncoder::new(4);
        let widths = [1u8, 4, 0];
        let mut vals = vec![[0.5, 0.0, 0.0, 0.0], [1.0, 0.5, 0.25, 0.0], [9.0; 4]];
        let mut out = Vec::new();
        assert!(enc.encode(&vals, &widths, 1, 0, &mut out).unwrap());
        let h = Lxb1Header::decode(&out[0]).unwrap();
        assert!(h.flags.has(FrameFlags::KEYFRAME));
        assert_eq!(
            decode(&out[0][32..]).unwrap().len(),
            2,
            "width-0 slots are skipped"
        );
        // Nothing changed: nothing sent.
        assert!(!enc.encode(&vals, &widths, 1, 10, &mut out).unwrap());
        vals[0][0] = 0.75;
        assert!(enc.encode(&vals, &widths, 1, 20, &mut out).unwrap());
        let last = out.last().unwrap();
        assert!(
            !Lxb1Header::decode(last)
                .unwrap()
                .flags
                .has(FrameFlags::KEYFRAME)
        );
        assert_eq!(
            decode(&last[32..]).unwrap(),
            vec![ValueEntry::Scalar {
                slot: 0,
                value: 0.75
            }]
        );
        assert!(
            enc.encode(&vals, &widths, 2, 30, &mut out).unwrap(),
            "epoch change"
        );
        assert!(
            enc.encode(&vals, &widths, 2, 30 + KEYFRAME_INTERVAL_NS, &mut out)
                .unwrap()
        );
        assert_eq!(Lxb1Header::decode(out.last().unwrap()).unwrap().seq, 3);
    }
}
