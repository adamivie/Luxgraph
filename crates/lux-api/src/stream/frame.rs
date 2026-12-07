//! Frame ↔ message framing (01 §10.8): one encoded frame payload becomes one or more LXB1
//! messages of at most [`MAX_CHUNK`] payload bytes each; [`Reassembler`] reverses it.

use std::sync::Arc;

use super::{FrameFlags, HEADER_LEN, Lxb1Error, Lxb1Header, MAX_CHUNK, MAX_CHUNKS, StreamKind};

/// Identity of one encoded frame, shared by all of its chunks.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FrameMeta {
    /// Kind.
    pub kind: StreamKind,
    /// Frame flags (`KEYFRAME`, `LZ4`, `DELTA`, `FROZEN`); `LAST_CHUNK` is added on the last
    /// chunk by [`split`].
    pub flags: FrameFlags,
    /// Stream id.
    pub stream_id: u16,
    /// Per-stream sequence number.
    pub seq: u32,
    /// Low 32 bits of the show epoch.
    pub epoch_lo: u32,
    /// Engine `MonoNs` of the frame.
    pub frame_time_ns: u64,
}

/// Split `payload` into LXB1 messages of at most `max_chunk` payload bytes (clamped to
/// `1..=MAX_CHUNK`) and append them to `out`. An empty payload still produces one message.
///
/// # Errors
/// [`Lxb1Error::FrameTooLarge`] if more than [`MAX_CHUNKS`] chunks would be needed.
pub fn split(
    meta: &FrameMeta,
    payload: &[u8],
    max_chunk: usize,
    out: &mut Vec<Arc<[u8]>>,
) -> Result<(), Lxb1Error> {
    let max_chunk = max_chunk.clamp(1, MAX_CHUNK);
    let count = payload.len().div_ceil(max_chunk).max(1);
    if count > MAX_CHUNKS {
        return Err(Lxb1Error::FrameTooLarge);
    }
    let chunk_count = u16::try_from(count).map_err(|_| Lxb1Error::FrameTooLarge)?;
    let flags = FrameFlags(meta.flags.0 & !FrameFlags::LAST_CHUNK);
    for i in 0..count {
        let start = i * max_chunk;
        let end = (start + max_chunk).min(payload.len());
        let body = payload.get(start..end).unwrap_or(&[]);
        let last = i + 1 == count;
        let header = Lxb1Header {
            kind: meta.kind,
            flags: if last {
                flags.with(FrameFlags::LAST_CHUNK)
            } else {
                flags
            },
            stream_id: meta.stream_id,
            seq: meta.seq,
            epoch_lo: meta.epoch_lo,
            frame_time_ns: meta.frame_time_ns,
            payload_len: u32::try_from(body.len()).map_err(|_| Lxb1Error::ChunkTooLarge)?,
            chunk_index: u16::try_from(i).map_err(|_| Lxb1Error::FrameTooLarge)?,
            chunk_count,
        };
        let mut msg = Vec::with_capacity(HEADER_LEN + body.len());
        msg.extend_from_slice(&header.encode());
        msg.extend_from_slice(body);
        out.push(Arc::from(msg));
    }
    Ok(())
}

/// A complete frame produced by [`Reassembler::push`].
#[derive(Debug, PartialEq, Eq)]
pub struct Assembled<'a> {
    /// Header of the first chunk (frame flags; `payload_len` is that chunk's length).
    pub header: Lxb1Header,
    /// The whole frame payload.
    pub payload: &'a [u8],
}

/// Reassembles chunked frames of one stream. Keeps at most one frame in assembly: a chunk
/// with a different `seq`, or an out-of-order chunk, discards the partial frame (counted in
/// [`Reassembler::discarded`]).
#[derive(Debug, Default)]
pub struct Reassembler {
    buf: Vec<u8>,
    first: Option<Lxb1Header>,
    next_index: u16,
    discarded: u64,
}

impl Reassembler {
    /// New, empty.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Partial frames discarded so far.
    #[must_use]
    pub const fn discarded(&self) -> u64 {
        self.discarded
    }

    fn reset(&mut self, discard: bool) {
        if discard && self.first.is_some() {
            self.discarded += 1;
        }
        self.first = None;
        self.next_index = 0;
        self.buf.clear();
    }

    /// Feed one whole binary message. Returns the frame once its last chunk arrived.
    ///
    /// # Errors
    /// Header errors ([`Lxb1Header::decode`]) and chunk range errors; the partial frame is
    /// discarded on error.
    pub fn push<'a>(&'a mut self, msg: &'a [u8]) -> Result<Option<Assembled<'a>>, Lxb1Error> {
        let header = Lxb1Header::decode(msg)?;
        let count = usize::from(header.chunk_count);
        if count == 0 || count > MAX_CHUNKS || header.chunk_index >= header.chunk_count {
            self.reset(true);
            return Err(Lxb1Error::BadChunk);
        }
        if msg.len() - HEADER_LEN > MAX_CHUNK {
            self.reset(true);
            return Err(Lxb1Error::ChunkTooLarge);
        }
        let body = &msg[HEADER_LEN..];
        if count == 1 {
            self.reset(true);
            return Ok(Some(Assembled {
                header,
                payload: body,
            }));
        }
        let continues = self.first.is_some_and(|f| {
            f.seq == header.seq
                && f.chunk_count == header.chunk_count
                && f.stream_id == header.stream_id
                && f.kind == header.kind
        }) && header.chunk_index == self.next_index;
        if !continues {
            self.reset(true);
            if header.chunk_index != 0 {
                // Joined mid-frame: wait for the next frame's first chunk.
                self.discarded += 1;
                return Ok(None);
            }
            self.first = Some(header);
        }
        self.buf.extend_from_slice(body);
        self.next_index = header.chunk_index + 1;
        if self.next_index < header.chunk_count {
            return Ok(None);
        }
        let first = self.first.take().unwrap_or(header);
        self.next_index = 0;
        Ok(Some(Assembled {
            header: first,
            payload: &self.buf,
        }))
    }
}

/// Split a concatenation of whole LXB1 messages (the fixture file format) into messages.
///
/// # Errors
/// [`Lxb1Error::Short`] / [`Lxb1Error::LengthMismatch`] on a truncated file.
pub fn split_messages(mut bytes: &[u8]) -> Result<Vec<&[u8]>, Lxb1Error> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let Some(len) = bytes.get(24..28) else {
            return Err(Lxb1Error::Short);
        };
        let len = u32::from_le_bytes([len[0], len[1], len[2], len[3]]);
        let total = HEADER_LEN + usize::try_from(len).map_err(|_| Lxb1Error::LengthMismatch)?;
        if bytes.len() < total {
            return Err(Lxb1Error::LengthMismatch);
        }
        let (msg, rest) = bytes.split_at(total);
        out.push(msg);
        bytes = rest;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn meta(seq: u32) -> FrameMeta {
        FrameMeta {
            kind: StreamKind::Pixels,
            flags: FrameFlags(FrameFlags::KEYFRAME),
            stream_id: 7,
            seq,
            epoch_lo: 3,
            frame_time_ns: 42,
        }
    }

    #[test]
    fn split_and_reassemble() {
        let payload: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        let mut msgs = Vec::new();
        split(&meta(1), &payload, 4096, &mut msgs).unwrap();
        assert_eq!(msgs.len(), 3);
        for (i, m) in msgs.iter().enumerate() {
            let h = Lxb1Header::decode(m).unwrap();
            assert_eq!(usize::from(h.chunk_index), i);
            assert_eq!(h.chunk_count, 3);
            assert!(h.flags.has(FrameFlags::KEYFRAME));
            assert_eq!(h.flags.has(FrameFlags::LAST_CHUNK), i == 2);
        }
        let mut r = Reassembler::new();
        assert_eq!(r.push(&msgs[0]).unwrap(), None);
        assert_eq!(r.push(&msgs[1]).unwrap(), None);
        let f = r.push(&msgs[2]).unwrap().unwrap();
        assert_eq!(f.payload, &payload[..]);
        assert_eq!(f.header.chunk_index, 0);
        assert_eq!(r.discarded(), 0);
    }

    #[test]
    fn empty_payload_is_one_message() {
        let mut msgs = Vec::new();
        split(&meta(1), &[], MAX_CHUNK, &mut msgs).unwrap();
        assert_eq!(msgs.len(), 1);
        let mut r = Reassembler::new();
        assert_eq!(r.push(&msgs[0]).unwrap().unwrap().payload, &[] as &[u8]);
    }

    #[test]
    fn interrupted_frame_is_discarded() {
        let payload = vec![1u8; 9000];
        let (mut a, mut b) = (Vec::new(), Vec::new());
        split(&meta(1), &payload, 4096, &mut a).unwrap();
        split(&meta(2), &payload, 4096, &mut b).unwrap();
        let mut r = Reassembler::new();
        assert_eq!(r.push(&a[0]).unwrap(), None);
        // Frame 2 starts before frame 1 finished.
        assert_eq!(r.push(&b[0]).unwrap(), None);
        assert_eq!(r.discarded(), 1);
        assert_eq!(r.push(&b[1]).unwrap(), None);
        assert!(r.push(&b[2]).unwrap().is_some());
        // A stray middle chunk never yields a frame.
        assert_eq!(r.push(&a[1]).unwrap(), None);
        assert_eq!(r.discarded(), 2);
    }

    #[test]
    fn too_many_chunks() {
        let payload = vec![0u8; MAX_CHUNKS * 16 + 1];
        let mut msgs = Vec::new();
        assert_eq!(
            split(&meta(0), &payload, 16, &mut msgs),
            Err(Lxb1Error::FrameTooLarge)
        );
    }

    #[test]
    fn split_messages_roundtrip() {
        let mut msgs = Vec::new();
        split(&meta(0), &[1, 2, 3], MAX_CHUNK, &mut msgs).unwrap();
        split(&meta(1), &[4, 5], MAX_CHUNK, &mut msgs).unwrap();
        let file: Vec<u8> = msgs.iter().flat_map(|m| m.iter().copied()).collect();
        let parts = split_messages(&file).unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[1], &*msgs[1]);
        assert_eq!(
            split_messages(&file[..file.len() - 1]),
            Err(Lxb1Error::LengthMismatch)
        );
    }
}
