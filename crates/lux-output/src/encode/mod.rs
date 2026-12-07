//! Protocol encoders (04 §8): static config, packet templates and per-send header patching.
//!
//! Byte layouts live in the protocol modules ([`artnet`], [`sacn`], [`ddp`]) as allocation-free
//! writers into caller buffers. [`EncoderKind`] is the closed, statically dispatched set used by
//! the plan compiler (header templates, compile time) and the Output thread
//! ([`EncoderKind::patch`] / [`EncoderKind::patch_sync`], RT-safe: a few byte stores, no
//! allocation, no panics).
//!
//! Golden byte-layout tests are in `tests/golden_packets.rs`; decoder round trips in
//! `tests/roundtrip.rs`.

pub mod artnet;
pub mod ddp;
pub mod sacn;

use lux_core::time::{FrameIndex, MonoNs};

use crate::plan::{PacketPlan, packet_flags};

/// Art-Net UDP port.
pub const ARTNET_PORT: u16 = artnet::PORT;
/// sACN UDP port.
pub const SACN_PORT: u16 = sacn::PORT;
/// DDP UDP port.
pub const DDP_PORT: u16 = ddp::PORT;

/// Encoding error (compile-time template building and standalone packet writers).
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EncodeError {
    /// The output buffer is shorter than the packet.
    #[error("buffer too small: need {need} bytes, have {have}")]
    BufferTooSmall {
        /// Bytes required.
        need: usize,
        /// Bytes available.
        have: usize,
    },
    /// A data length outside what the protocol allows.
    #[error("invalid length {len}: {what}")]
    InvalidLength {
        /// The offending length.
        len: usize,
        /// The rule that was violated.
        what: &'static str,
    },
    /// A universe / port-address outside the protocol's range.
    #[error("invalid universe {0}")]
    InvalidUniverse(u16),
    /// sACN priority above 200.
    #[error("invalid sACN priority {0} (max 200)")]
    InvalidPriority(u8),
}

/// Static Art-Net encoder config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtNetEncoder {
    /// Use the sequence field.
    pub sequence: bool,
    /// Send ArtSync after the frame.
    pub sync: bool,
}

/// Static sACN encoder config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SacnEncoder {
    /// Component id.
    pub cid: uuid::Uuid,
    /// Source name (≤ 63 bytes UTF-8; longer names are truncated at a character boundary).
    pub source_name: String,
    /// Priority (0..=200).
    pub priority: u8,
    /// Sync universe (0 = none). When set, data packets carry it as their synchronization
    /// address and set Force_Synchronization (04 §8.3.1, default 1 for safety, Q-04-7).
    pub sync_universe: u16,
    /// Preview option bit.
    pub preview: bool,
}

/// Static DDP encoder config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DdpEncoder {
    /// Max payload per packet.
    pub max_payload: u16,
    /// Data type byte (see [`ddp::data_type`]).
    pub data_type: u8,
    /// Destination id.
    pub dest_id: u8,
}

/// Encoder with static config (04 §8.1).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncoderKind {
    /// Art-Net 4.
    ArtNet(ArtNetEncoder),
    /// sACN.
    Sacn(SacnEncoder),
    /// DDP.
    Ddp(DdpEncoder),
}

/// Per-send context.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SendCtx {
    /// Frame being sent.
    pub frame: FrameIndex,
    /// Now.
    pub now: MonoNs,
    /// Stream-terminated (sACN shutdown).
    pub terminating: bool,
}

/// Sequence counters of one device (preallocated per `seq_slot`).
///
/// Each slot holds the value last written into a packet; [`EncoderKind::patch`] advances it.
/// Art-Net and sACN use one slot per universe; DDP numbers every packet of the device and
/// conventionally uses slot 0.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SeqState {
    /// Per slot.
    pub per_slot: Box<[u8]>,
}

impl SeqState {
    /// `slots` counters, all starting at 0 (the first patched packet carries 1).
    #[must_use]
    pub fn new(slots: usize) -> Self {
        Self {
            per_slot: vec![0; slots].into_boxed_slice(),
        }
    }
}

/// Longest prefix of `s` of at most `max` bytes that ends on a UTF-8 character boundary.
pub(crate) fn truncate_utf8(s: &str, max: usize) -> usize {
    if s.len() <= max {
        return s.len();
    }
    let mut n = max;
    while n > 0 && !s.is_char_boundary(n) {
        n -= 1;
    }
    n
}

impl EncoderKind {
    /// Header length for a data packet.
    #[must_use]
    pub fn header_len(&self) -> usize {
        match self {
            Self::ArtNet(_) => artnet::DMX_HEADER_LEN,
            Self::Sacn(_) => sacn::DATA_HEADER_LEN,
            Self::Ddp(_) => ddp::HEADER_LEN,
        }
    }

    /// Largest payload of one data packet (512 slots for Art-Net/sACN, `max_payload` for DDP).
    #[must_use]
    pub fn max_payload(&self) -> usize {
        match self {
            Self::ArtNet(_) => artnet::DMX_MAX_DATA,
            Self::Sacn(_) => sacn::MAX_SLOTS,
            Self::Ddp(c) => usize::from(c.max_payload),
        }
    }

    /// Checks the static config (compile time): sACN priority ≤ 200 and a valid sync universe;
    /// DDP `max_payload` in `1..=`[`ddp::MAX_PAYLOAD`].
    ///
    /// # Errors
    /// The first violated rule.
    pub fn validate(&self) -> Result<(), EncodeError> {
        match self {
            Self::ArtNet(_) => Ok(()),
            Self::Sacn(c) => {
                if c.priority > sacn::MAX_PRIORITY {
                    Err(EncodeError::InvalidPriority(c.priority))
                } else if c.sync_universe != 0 && !sacn::is_valid_universe(c.sync_universe) {
                    Err(EncodeError::InvalidUniverse(c.sync_universe))
                } else {
                    Ok(())
                }
            }
            Self::Ddp(c) => {
                if c.max_payload == 0 || c.max_payload > ddp::MAX_PAYLOAD {
                    Err(EncodeError::InvalidLength {
                        len: usize::from(c.max_payload),
                        what: "DDP max_payload must be in 1..=1458",
                    })
                } else {
                    Ok(())
                }
            }
        }
    }

    /// Writes the data-packet header template for `pkt` (compile time; payload length known).
    ///
    /// * Art-Net: `pkt.universe` is the 15-bit port-address; `payload_len` must be even, 2..=512.
    ///   Sequence is written as 0 and patched per send.
    /// * sACN: `pkt.universe` in 1..=63999, `payload_len` 1..=512 slots; sequence 0, options
    ///   (preview, force-sync) prefilled; terminated bit patched per send.
    /// * DDP: data offset = `pkt.payload.start` (byte offset within the device stream, 04
    ///   §8.3b); push set if `pkt.flags` has [`packet_flags::LAST_OF_FRAME`];
    ///   `payload_len ≤ max_payload`.
    ///
    /// Returns the header length written.
    ///
    /// # Errors
    /// [`EncodeError`] if a field is out of range or `out` is shorter than
    /// [`Self::header_len`].
    pub fn write_header_template(
        &self,
        pkt: &PacketPlan,
        payload_len: u16,
        out: &mut [u8],
    ) -> Result<usize, EncodeError> {
        match self {
            Self::ArtNet(_) => {
                let port = artnet::PortAddress::from_raw(pkt.universe)
                    .ok_or(EncodeError::InvalidUniverse(pkt.universe))?;
                artnet::write_dmx_header(out, 0, 0, port, usize::from(payload_len))
            }
            Self::Sacn(c) => {
                let mut options = 0;
                if c.preview {
                    options |= sacn::options::PREVIEW_DATA;
                }
                if c.sync_universe != 0 {
                    options |= sacn::options::FORCE_SYNCHRONIZATION;
                }
                sacn::write_data_header(
                    out,
                    &sacn::DataHeader {
                        cid: *c.cid.as_bytes(),
                        source_name: &c.source_name,
                        priority: c.priority,
                        sync_universe: c.sync_universe,
                        sequence: 0,
                        options,
                        universe: pkt.universe,
                        slot_count: payload_len,
                    },
                )
            }
            Self::Ddp(c) => {
                if payload_len > c.max_payload {
                    return Err(EncodeError::InvalidLength {
                        len: usize::from(payload_len),
                        what: "DDP payload exceeds max_payload",
                    });
                }
                let push = pkt.flags & packet_flags::LAST_OF_FRAME != 0;
                ddp::Header {
                    flags: if push { ddp::flags::PUSH } else { 0 },
                    sequence: 0,
                    data_type: c.data_type,
                    id: c.dest_id,
                    offset: pkt.payload.start,
                    length: payload_len,
                    timecode: None,
                }
                .write(out)
            }
        }
    }

    /// Patches per-send fields (sequence, flags, terminated bit) into a header copy. RT-safe:
    /// no allocation, never panics (a short header or unknown `seq_slot` leaves the affected
    /// bytes untouched; both are plan bugs caught by `debug_assert!`).
    ///
    /// * Art-Net: sequence 1..=255 per slot (skipping 0) when enabled, else 0.
    /// * sACN: sequence +1 (wrapping) per slot; Stream_Terminated follows `cx.terminating`.
    /// * DDP: sequence cycles 1..=15 per slot, advanced once per packet (DDP spec: "incremented
    ///   with each new packet sent").
    #[inline]
    pub fn patch(&self, hdr: &mut [u8], pkt: &PacketPlan, seq: &mut SeqState, cx: &SendCtx) {
        debug_assert!(
            hdr.len() >= self.header_len(),
            "header shorter than template"
        );
        let slot = seq.per_slot.get_mut(usize::from(pkt.seq_slot));
        debug_assert!(slot.is_some(), "seq_slot out of range");
        match self {
            Self::ArtNet(c) => {
                let value = match (c.sequence, slot) {
                    (true, Some(s)) => {
                        *s = artnet::next_sequence(*s);
                        *s
                    }
                    _ => 0,
                };
                if let Some(b) = hdr.get_mut(artnet::DMX_SEQUENCE_OFFSET) {
                    *b = value;
                }
            }
            Self::Sacn(_) => {
                if let (Some(s), Some(b)) = (slot, hdr.get_mut(sacn::DATA_SEQUENCE_OFFSET)) {
                    *s = s.wrapping_add(1);
                    *b = *s;
                }
                if let Some(o) = hdr.get_mut(sacn::DATA_OPTIONS_OFFSET) {
                    if cx.terminating {
                        *o |= sacn::options::STREAM_TERMINATED;
                    } else {
                        *o &= !sacn::options::STREAM_TERMINATED;
                    }
                }
            }
            Self::Ddp(_) => {
                if let (Some(s), Some(b)) = (slot, hdr.get_mut(ddp::SEQUENCE_OFFSET)) {
                    *s = ddp::next_sequence(*s);
                    *b = *s;
                }
            }
        }
    }

    /// Sync packet template (ArtSync / sACN sync), if this encoder sends one. sACN templates
    /// carry sequence 0; patch it per send with [`Self::patch_sync`]. Returns `None` for an
    /// invalid sync universe (rejected earlier by [`Self::validate`]).
    #[must_use]
    pub fn sync_template(&self) -> Option<Box<[u8]>> {
        match self {
            Self::ArtNet(c) if c.sync => {
                let mut b = [0u8; artnet::SYNC_LEN];
                artnet::write_sync(&mut b).ok()?;
                Some(Box::new(b))
            }
            Self::Sacn(c) if c.sync_universe != 0 => {
                let mut b = [0u8; sacn::SYNC_LEN];
                sacn::write_sync(&mut b, c.cid.as_bytes(), 0, c.sync_universe).ok()?;
                Some(Box::new(b))
            }
            _ => None,
        }
    }

    /// Patches a sync packet copy before sending (sACN: the sync stream's own sequence counter,
    /// one per sync address; ArtSync has no per-send fields). RT-safe.
    #[inline]
    pub fn patch_sync(&self, sync: &mut [u8], seq: &mut u8) {
        if let Self::Sacn(_) = self
            && let Some(b) = sync.get_mut(sacn::SYNC_SEQUENCE_OFFSET)
        {
            *seq = seq.wrapping_add(1);
            *b = *seq;
        }
    }

    /// Default UDP port.
    #[must_use]
    pub fn default_port(&self) -> u16 {
        match self {
            Self::ArtNet(_) => ARTNET_PORT,
            Self::Sacn(_) => SACN_PORT,
            Self::Ddp(_) => DDP_PORT,
        }
    }

    /// Protocol name used in layouts and logs.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::ArtNet(_) => "artnet",
            Self::Sacn(_) => "sacn",
            Self::Ddp(_) => "ddp",
        }
    }
}

/// sACN multicast group of a universe: 239.255.{hi}.{lo}.
#[must_use]
pub fn sacn_multicast_addr(universe: u16) -> std::net::Ipv4Addr {
    sacn::multicast_addr(universe)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(universe: u16, start: u32, flags: u8) -> PacketPlan {
        PacketPlan {
            hdr: 0..0,
            payload: start..start + 6,
            seq_slot: 0,
            universe,
            flags,
        }
    }

    fn cx(terminating: bool) -> SendCtx {
        SendCtx {
            frame: FrameIndex::default(),
            now: MonoNs::default(),
            terminating,
        }
    }

    #[test]
    fn multicast_group() {
        assert_eq!(
            sacn_multicast_addr(1),
            std::net::Ipv4Addr::new(239, 255, 0, 1)
        );
        assert_eq!(
            sacn_multicast_addr(0x1234),
            std::net::Ipv4Addr::new(239, 255, 0x12, 0x34)
        );
    }

    #[test]
    fn truncation() {
        assert_eq!(truncate_utf8("abc", 5), 3);
        assert_eq!(truncate_utf8("abc", 2), 2);
        assert_eq!(truncate_utf8("aé", 2), 1);
        assert_eq!(truncate_utf8("é", 0), 0);
    }

    #[test]
    fn artnet_patch_sequence() {
        let e = EncoderKind::ArtNet(ArtNetEncoder {
            sequence: true,
            sync: true,
        });
        let p = pkt(0x0102, 0, 0);
        let mut h = [0u8; 18];
        assert_eq!(e.write_header_template(&p, 6, &mut h), Ok(18));
        let mut seq = SeqState::new(1);
        seq.per_slot[0] = 254;
        e.patch(&mut h, &p, &mut seq, &cx(false));
        assert_eq!(h[12], 255);
        e.patch(&mut h, &p, &mut seq, &cx(false));
        assert_eq!(h[12], 1);
        assert_eq!(e.sync_template().map(|b| b.len()), Some(14));

        let off = EncoderKind::ArtNet(ArtNetEncoder {
            sequence: false,
            sync: false,
        });
        off.patch(&mut h, &p, &mut seq, &cx(false));
        assert_eq!(h[12], 0);
        assert!(off.sync_template().is_none());
        assert_eq!(
            e.write_header_template(&pkt(0x8000, 0, 0), 6, &mut h),
            Err(EncodeError::InvalidUniverse(0x8000))
        );
    }

    #[test]
    fn sacn_patch_terminated_and_sync() {
        let e = EncoderKind::Sacn(SacnEncoder {
            cid: uuid::Uuid::from_bytes([7; 16]),
            source_name: "LuxGraph".into(),
            priority: 100,
            sync_universe: 7962,
            preview: true,
        });
        assert_eq!(e.validate(), Ok(()));
        let p = pkt(1, 0, 0);
        let mut h = [0u8; 126];
        e.write_header_template(&p, 6, &mut h).unwrap();
        assert_eq!(h[112], 0x80 | 0x20);
        let mut seq = SeqState::new(1);
        seq.per_slot[0] = 255;
        e.patch(&mut h, &p, &mut seq, &cx(true));
        assert_eq!((h[111], h[112]), (0, 0x80 | 0x40 | 0x20));
        e.patch(&mut h, &p, &mut seq, &cx(false));
        assert_eq!((h[111], h[112]), (1, 0x80 | 0x20));

        let mut s = e.sync_template().unwrap();
        assert_eq!(s.len(), 49);
        let mut ss = 0u8;
        e.patch_sync(&mut s, &mut ss);
        e.patch_sync(&mut s, &mut ss);
        assert_eq!(s[44], 2);
    }

    #[test]
    fn ddp_template_and_patch() {
        let e = EncoderKind::Ddp(DdpEncoder {
            max_payload: 1440,
            data_type: 0x0B,
            dest_id: 1,
        });
        let p = pkt(0, 1440, packet_flags::LAST_OF_FRAME);
        let mut h = [0u8; 10];
        e.write_header_template(&p, 6, &mut h).unwrap();
        assert_eq!(h, [0x41, 0, 0x0B, 1, 0, 0, 0x05, 0xA0, 0, 6]);
        let mut seq = SeqState::new(1);
        for want in [1u8, 2, 3] {
            e.patch(&mut h, &p, &mut seq, &cx(false));
            assert_eq!(h[1], want);
        }
        assert!(e.sync_template().is_none());
        assert!(e.write_header_template(&p, 1441, &mut h).is_err());
    }

    #[test]
    fn validate_rules() {
        let bad = EncoderKind::Sacn(SacnEncoder {
            cid: uuid::Uuid::nil(),
            source_name: String::new(),
            priority: 201,
            sync_universe: 0,
            preview: false,
        });
        assert_eq!(bad.validate(), Err(EncodeError::InvalidPriority(201)));
        let ddp = EncoderKind::Ddp(DdpEncoder {
            max_payload: 2000,
            data_type: 1,
            dest_id: 1,
        });
        assert!(ddp.validate().is_err());
        assert_eq!(ddp.max_payload(), 2000);
        assert_eq!(ddp.header_len(), 10);
    }
}
