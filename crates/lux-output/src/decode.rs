//! Packet decoders shared with `tools/lux-recv` (and the IO thread's input path later), 04 §8.8.
//!
//! Decoders borrow from the datagram, never allocate and never index past the received length
//! (every access is bounds-checked; see the "never panics" proptests). They are strict about
//! identifiers, vectors and length fields, and lenient where the standards ask receivers to be
//! (odd ArtDmx lengths, legacy short ArtPoll/ArtPollReply, trailing bytes after a PDU).

use crate::encode::{artnet, ddp, sacn};

/// Protocol of a received datagram.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Protocol {
    /// Art-Net (port 6454).
    ArtNet,
    /// sACN (port 5568).
    Sacn,
    /// DDP (port 4048).
    Ddp,
}

impl Protocol {
    /// Standard UDP port.
    #[must_use]
    pub const fn port(self) -> u16 {
        match self {
            Self::ArtNet => artnet::PORT,
            Self::Sacn => sacn::PORT,
            Self::Ddp => ddp::PORT,
        }
    }

    /// Protocol listening on a standard UDP port.
    #[must_use]
    pub const fn from_port(port: u16) -> Option<Self> {
        match port {
            artnet::PORT => Some(Self::ArtNet),
            sacn::PORT => Some(Self::Sacn),
            ddp::PORT => Some(Self::Ddp),
            _ => None,
        }
    }

    /// Name as used in layouts (`artnet`, `sacn`, `ddp`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::ArtNet => "artnet",
            Self::Sacn => "sacn",
            Self::Ddp => "ddp",
        }
    }
}

/// A decoded packet borrowing its payload from the datagram.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Decoded<'a> {
    /// ArtDmx.
    ArtDmx {
        /// 15-bit port-address.
        universe: u16,
        /// Sequence (0 = disabled).
        sequence: u8,
        /// Physical input port (informational).
        physical: u8,
        /// DMX data (1..=512 bytes; the standard requires even 2..=512, odd is tolerated).
        data: &'a [u8],
    },
    /// ArtSync.
    ArtSync,
    /// ArtPoll.
    ArtPoll(artnet::ArtPoll),
    /// ArtPollReply (borrowed view; fields past the received length read as `None`).
    ArtPollReply(ArtPollReplyView<'a>),
    /// sACN data packet.
    SacnData {
        /// Source CID (UUID bytes).
        cid: [u8; 16],
        /// Source name (up to the first NUL; empty if not UTF-8).
        source_name: &'a str,
        /// Universe.
        universe: u16,
        /// Priority.
        priority: u8,
        /// Sequence.
        sequence: u8,
        /// Synchronization address (0 = none).
        sync_universe: u16,
        /// Stream_Terminated option bit.
        terminated: bool,
        /// Preview_Data option bit.
        preview: bool,
        /// Force_Synchronization option bit.
        force_sync: bool,
        /// Slots after the start code.
        data: &'a [u8],
    },
    /// sACN universe sync packet.
    SacnSync {
        /// Source CID (UUID bytes).
        cid: [u8; 16],
        /// Sync universe.
        sync_universe: u16,
        /// Sequence.
        sequence: u8,
    },
    /// DDP data packet (write; not query, reply or storage).
    Ddp {
        /// Byte offset.
        offset: u32,
        /// Push flag.
        push: bool,
        /// Sequence (1..=15, 0 = unused).
        sequence: u8,
        /// Data type.
        data_type: u8,
        /// Destination id.
        id: u8,
        /// Timecode, when the T flag is set.
        timecode: Option<u32>,
        /// Payload.
        data: &'a [u8],
    },
}

/// Decode error.
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    /// Shorter than the protocol header.
    #[error("packet too short")]
    TooShort,
    /// Not this protocol (bad ID / vector).
    #[error("not a {0:?} packet")]
    WrongProtocol(Protocol),
    /// Recognised protocol, unsupported opcode/vector (e.g. ArtTodRequest, sACN discovery,
    /// non-zero START code, DDP query).
    #[error("unsupported packet type")]
    Unsupported,
    /// Length fields inconsistent.
    #[error("malformed packet")]
    Malformed,
}

/// Decodes one datagram of `proto`.
///
/// # Errors
/// [`DecodeError`] for short, foreign or malformed packets.
pub fn decode(proto: Protocol, packet: &[u8]) -> Result<Decoded<'_>, DecodeError> {
    match proto {
        Protocol::ArtNet => decode_artnet(packet),
        Protocol::Sacn => decode_sacn(packet),
        Protocol::Ddp => decode_ddp(packet),
    }
}

#[inline]
fn be16(p: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*p.get(at)?, *p.get(at + 1)?]))
}

#[inline]
fn le16(p: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*p.get(at)?, *p.get(at + 1)?]))
}

#[inline]
fn be32(p: &[u8], at: usize) -> Option<u32> {
    let b = p.get(at..at + 4)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

#[inline]
fn arr<const N: usize>(p: &[u8], at: usize) -> Option<[u8; N]> {
    p.get(at..at + N)?.try_into().ok()
}

fn decode_artnet(p: &[u8]) -> Result<Decoded<'_>, DecodeError> {
    if p.len() < artnet::PREFIX_LEN {
        return Err(DecodeError::TooShort);
    }
    if p.get(..8) != Some(&artnet::ID[..]) {
        return Err(DecodeError::WrongProtocol(Protocol::ArtNet));
    }
    let opcode = le16(p, 8).ok_or(DecodeError::TooShort)?;
    match opcode {
        artnet::OP_DMX => {
            if p.len() < artnet::DMX_HEADER_LEN {
                return Err(DecodeError::TooShort);
            }
            let len = usize::from(be16(p, 16).ok_or(DecodeError::TooShort)?);
            if len == 0 || len > artnet::DMX_MAX_DATA {
                return Err(DecodeError::Malformed);
            }
            let data = p
                .get(artnet::DMX_HEADER_LEN..artnet::DMX_HEADER_LEN + len)
                .ok_or(DecodeError::Malformed)?;
            Ok(Decoded::ArtDmx {
                universe: artnet::PortAddress::from_wire(p[14], p[15]).raw(),
                sequence: p[12],
                physical: p[13],
                data,
            })
        }
        artnet::OP_SYNC => {
            if p.len() < artnet::SYNC_LEN {
                return Err(DecodeError::TooShort);
            }
            Ok(Decoded::ArtSync)
        }
        artnet::OP_POLL => {
            if p.len() < artnet::POLL_MIN_LEN {
                return Err(DecodeError::TooShort);
            }
            // Fields added in later revisions are optional (Wireshark does the same).
            let (target_top, target_bottom) = match (be16(p, 14), be16(p, 16)) {
                (Some(t), Some(b)) => (t, b),
                _ => (0, 0),
            };
            let (esta_man, oem) = match (be16(p, 18), be16(p, 20)) {
                (Some(e), Some(o)) => (e, o),
                _ => (0, artnet::OEM_UNKNOWN),
            };
            Ok(Decoded::ArtPoll(artnet::ArtPoll {
                prot_ver: be16(p, 10).ok_or(DecodeError::TooShort)?,
                flags: p[12],
                diag_priority: p[13],
                target_top,
                target_bottom,
                esta_man,
                oem,
            }))
        }
        artnet::OP_POLL_REPLY => {
            if p.len() < artnet::POLL_REPLY_MIN_LEN {
                return Err(DecodeError::TooShort);
            }
            Ok(Decoded::ArtPollReply(ArtPollReplyView { raw: p }))
        }
        _ => Err(DecodeError::Unsupported),
    }
}

/// Checks a `Flags & Length` field at `at`: flags nibble 0x7 and a PDU that ends at or before
/// the end of the datagram. Returns the PDU end offset.
fn pdu_end(p: &[u8], at: usize) -> Result<usize, DecodeError> {
    let fl = be16(p, at).ok_or(DecodeError::TooShort)?;
    if fl & 0xF000 != 0x7000 {
        return Err(DecodeError::Malformed);
    }
    let end = at + usize::from(fl & 0x0FFF);
    if end > p.len() {
        return Err(DecodeError::Malformed);
    }
    Ok(end)
}

fn decode_sacn(p: &[u8]) -> Result<Decoded<'_>, DecodeError> {
    if p.len() < sacn::ROOT_LEN {
        return Err(DecodeError::TooShort);
    }
    if be16(p, 0) != Some(sacn::PREAMBLE_SIZE)
        || be16(p, 2) != Some(sacn::POSTAMBLE_SIZE)
        || p.get(4..16) != Some(&sacn::ACN_PACKET_ID[..])
    {
        return Err(DecodeError::WrongProtocol(Protocol::Sacn));
    }
    let root_end = pdu_end(p, 16)?;
    let cid: [u8; 16] = arr(p, 22).ok_or(DecodeError::TooShort)?;
    match be32(p, 18).ok_or(DecodeError::TooShort)? {
        sacn::VECTOR_ROOT_E131_DATA => {
            if root_end < sacn::DATA_HEADER_LEN {
                return Err(DecodeError::TooShort);
            }
            let p = &p[..root_end];
            let framing_end = pdu_end(p, 38)?;
            if be32(p, 40) != Some(sacn::VECTOR_E131_DATA_PACKET) {
                return Err(DecodeError::Unsupported);
            }
            let dmp_end = pdu_end(p, 115)?;
            if framing_end != root_end || dmp_end != framing_end {
                return Err(DecodeError::Malformed);
            }
            if p[117] != sacn::VECTOR_DMP_SET_PROPERTY
                || p[118] != sacn::DMP_ADDRESS_DATA_TYPE
                || be16(p, 119) != Some(0)
                || be16(p, 121) != Some(1)
            {
                return Err(DecodeError::Malformed);
            }
            let count = usize::from(be16(p, 123).ok_or(DecodeError::TooShort)?);
            // Property values = START code + slots, and must fill the DMP PDU exactly.
            if count == 0 || count > sacn::MAX_SLOTS + 1 || 125 + count != dmp_end {
                return Err(DecodeError::Malformed);
            }
            if p[125] != 0x00 {
                return Err(DecodeError::Unsupported);
            }
            let universe = be16(p, 113).ok_or(DecodeError::TooShort)?;
            if !sacn::is_valid_universe(universe) {
                return Err(DecodeError::Malformed);
            }
            let name = &p[44..44 + sacn::SOURCE_NAME_LEN];
            let options = p[112];
            Ok(Decoded::SacnData {
                cid,
                source_name: artnet::name_str(name).unwrap_or(""),
                universe,
                priority: p[108],
                sequence: p[111],
                sync_universe: be16(p, 109).ok_or(DecodeError::TooShort)?,
                terminated: options & sacn::options::STREAM_TERMINATED != 0,
                preview: options & sacn::options::PREVIEW_DATA != 0,
                force_sync: options & sacn::options::FORCE_SYNCHRONIZATION != 0,
                data: &p[sacn::DATA_HEADER_LEN..dmp_end],
            })
        }
        sacn::VECTOR_ROOT_E131_EXTENDED => {
            let p = &p[..root_end];
            if p.len() < 44 {
                return Err(DecodeError::TooShort);
            }
            let framing_end = pdu_end(p, 38)?;
            match be32(p, 40).ok_or(DecodeError::TooShort)? {
                sacn::VECTOR_E131_EXTENDED_SYNCHRONIZATION => {
                    if framing_end < sacn::SYNC_LEN {
                        return Err(DecodeError::TooShort);
                    }
                    Ok(Decoded::SacnSync {
                        cid,
                        sequence: p[44],
                        sync_universe: be16(p, 45).ok_or(DecodeError::TooShort)?,
                    })
                }
                _ => Err(DecodeError::Unsupported),
            }
        }
        _ => Err(DecodeError::Unsupported),
    }
}

fn decode_ddp(p: &[u8]) -> Result<Decoded<'_>, DecodeError> {
    if p.len() < ddp::HEADER_LEN {
        return Err(DecodeError::TooShort);
    }
    let flags = p[0];
    if flags & ddp::flags::VERSION_MASK != ddp::flags::VERSION_1 {
        return Err(DecodeError::WrongProtocol(Protocol::Ddp));
    }
    if flags & (ddp::flags::QUERY | ddp::flags::REPLY | ddp::flags::STORAGE) != 0 {
        return Err(DecodeError::Unsupported);
    }
    let (hdr, timecode) = if flags & ddp::flags::TIMECODE != 0 {
        let tc = be32(p, 10).ok_or(DecodeError::TooShort)?;
        (ddp::HEADER_LEN_TIMECODE, Some(tc))
    } else {
        (ddp::HEADER_LEN, None)
    };
    let len = usize::from(be16(p, 8).ok_or(DecodeError::TooShort)?);
    let data = p.get(hdr..hdr + len).ok_or(DecodeError::Malformed)?;
    Ok(Decoded::Ddp {
        offset: be32(p, 4).ok_or(DecodeError::TooShort)?,
        push: flags & ddp::flags::PUSH != 0,
        sequence: p[1] & 0x0F,
        data_type: p[2],
        id: p[3],
        timecode,
        data,
    })
}

/// Borrowed view of a received ArtPollReply (≥ 207 bytes). Fields beyond the received length
/// (legacy nodes) read as `None` / defaults; nothing indexes past the datagram.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ArtPollReplyView<'a> {
    raw: &'a [u8],
}

impl<'a> ArtPollReplyView<'a> {
    /// The datagram.
    #[must_use]
    pub fn raw(&self) -> &'a [u8] {
        self.raw
    }

    /// Node IPv4 address.
    #[must_use]
    pub fn ip(&self) -> [u8; 4] {
        arr(self.raw, 10).unwrap_or_default()
    }

    /// Port (little-endian on the wire).
    #[must_use]
    pub fn port(&self) -> u16 {
        le16(self.raw, 14).unwrap_or(0)
    }

    /// `NetSwitch` (port-address bits 14..8).
    #[must_use]
    pub fn net_switch(&self) -> u8 {
        self.raw.get(18).copied().unwrap_or(0)
    }

    /// `SubSwitch` (port-address bits 7..4).
    #[must_use]
    pub fn sub_switch(&self) -> u8 {
        self.raw.get(19).copied().unwrap_or(0)
    }

    /// Short name text.
    #[must_use]
    pub fn short_name(&self) -> Option<&'a str> {
        artnet::name_str(self.raw.get(26..44)?)
    }

    /// Long name text.
    #[must_use]
    pub fn long_name(&self) -> Option<&'a str> {
        artnet::name_str(self.raw.get(44..108)?)
    }

    /// Node report text.
    #[must_use]
    pub fn node_report(&self) -> Option<&'a str> {
        artnet::name_str(self.raw.get(108..172)?)
    }

    /// Number of ports (clamped to 4).
    #[must_use]
    pub fn num_ports(&self) -> usize {
        usize::from(be16(self.raw, 172).unwrap_or(0)).min(4)
    }

    /// Output port-address of port `i` (0..4).
    #[must_use]
    pub fn output_port_address(&self, i: usize) -> Option<artnet::PortAddress> {
        let sw = *self.raw.get(190..194)?.get(i)?;
        artnet::PortAddress::new(
            self.net_switch() & 0x7F,
            self.sub_switch() & 0x0F,
            sw & 0x0F,
        )
    }

    /// MAC address.
    #[must_use]
    pub fn mac(&self) -> [u8; 6] {
        arr(self.raw, 201).unwrap_or_default()
    }

    /// Bind index (`None` for legacy replies without it).
    #[must_use]
    pub fn bind_index(&self) -> Option<u8> {
        self.raw.get(211).copied()
    }

    /// Status2 (`None` for legacy replies without it).
    #[must_use]
    pub fn status2(&self) -> Option<u8> {
        self.raw.get(212).copied()
    }

    /// Max refresh rate in Hz (`None` if absent; 0 on the wire means 44 Hz).
    #[must_use]
    pub fn refresh_rate(&self) -> Option<u16> {
        be16(self.raw, 226)
    }

    /// Owned copy; absent trailing fields are zero.
    #[must_use]
    pub fn to_reply(&self) -> artnet::ArtPollReply {
        let r = self.raw;
        let b = |i: usize| r.get(i).copied().unwrap_or(0);
        artnet::ArtPollReply {
            ip: self.ip(),
            port: self.port(),
            vers_info: be16(r, 16).unwrap_or(0),
            net_switch: b(18),
            sub_switch: b(19),
            oem: be16(r, 20).unwrap_or(0),
            ubea_version: b(22),
            status1: b(23),
            esta_man: le16(r, 24).unwrap_or(0),
            short_name: arr(r, 26).unwrap_or([0; 18]),
            long_name: arr(r, 44).unwrap_or([0; 64]),
            node_report: arr(r, 108).unwrap_or([0; 64]),
            num_ports: be16(r, 172).unwrap_or(0),
            port_types: arr(r, 174).unwrap_or_default(),
            good_input: arr(r, 178).unwrap_or_default(),
            good_output_a: arr(r, 182).unwrap_or_default(),
            sw_in: arr(r, 186).unwrap_or_default(),
            sw_out: arr(r, 190).unwrap_or_default(),
            acn_priority: b(194),
            sw_macro: b(195),
            sw_remote: b(196),
            style: b(200),
            mac: self.mac(),
            bind_ip: arr(r, 207).unwrap_or_default(),
            bind_index: b(211),
            status2: b(212),
            good_output_b: arr(r, 213).unwrap_or_default(),
            status3: b(217),
            default_resp_uid: arr(r, 218).unwrap_or_default(),
            user: be16(r, 224).unwrap_or(0),
            refresh_rate: be16(r, 226).unwrap_or(0),
            background_queue_policy: b(228),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports() {
        for p in [Protocol::ArtNet, Protocol::Sacn, Protocol::Ddp] {
            assert_eq!(Protocol::from_port(p.port()), Some(p));
        }
        assert_eq!(Protocol::from_port(80), None);
        assert_eq!(Protocol::Sacn.name(), "sacn");
    }

    #[test]
    fn artnet_errors() {
        assert_eq!(
            decode(Protocol::ArtNet, b"Art-Net"),
            Err(DecodeError::TooShort)
        );
        assert_eq!(
            decode(Protocol::ArtNet, b"Art-Nex\0\0\x50"),
            Err(DecodeError::WrongProtocol(Protocol::ArtNet))
        );
        // OpTodRequest
        assert_eq!(
            decode(Protocol::ArtNet, b"Art-Net\0\x00\x80\0\x0e"),
            Err(DecodeError::Unsupported)
        );
        // ArtDmx claiming 4 bytes, carrying 2
        let mut p = [0u8; 20];
        let n = artnet::write_dmx(&mut p, 0, 0, artnet::PortAddress::default(), &[1, 2]).unwrap();
        assert_eq!(n, 20);
        p[17] = 4;
        assert_eq!(decode(Protocol::ArtNet, &p), Err(DecodeError::Malformed));
        p[17] = 0;
        assert_eq!(decode(Protocol::ArtNet, &p), Err(DecodeError::Malformed));
        assert_eq!(
            decode(Protocol::ArtNet, &p[..17]),
            Err(DecodeError::TooShort)
        );
    }

    #[test]
    fn artnet_odd_length_tolerated() {
        let mut p = [0u8; 22];
        artnet::write_dmx(&mut p, 9, 0, artnet::PortAddress::default(), &[1, 2, 3, 0]).unwrap();
        p[17] = 3;
        match decode(Protocol::ArtNet, &p[..21]) {
            Ok(Decoded::ArtDmx { data, sequence, .. }) => {
                assert_eq!(data, &[1, 2, 3]);
                assert_eq!(sequence, 9);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn legacy_artpoll() {
        let mut p = [0u8; 22];
        artnet::ArtPoll::default().encode(&mut p).unwrap();
        match decode(Protocol::ArtNet, &p[..14]) {
            Ok(Decoded::ArtPoll(poll)) => {
                assert_eq!(poll.flags, artnet::poll_flags::REPLY_ON_CHANGE);
                assert_eq!(poll.target_top, 0);
                assert_eq!(poll.oem, artnet::OEM_UNKNOWN);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn legacy_artpollreply() {
        let mut r = artnet::ArtPollReply {
            ip: [2, 0, 0, 7],
            net_switch: 1,
            sub_switch: 2,
            sw_out: [3, 4, 5, 6],
            num_ports: 4,
            mac: [1, 2, 3, 4, 5, 6],
            bind_index: 1,
            refresh_rate: 100,
            ..Default::default()
        };
        artnet::set_name(&mut r.short_name, "node");
        let mut b = [0u8; 239];
        r.encode(&mut b).unwrap();
        let Ok(Decoded::ArtPollReply(v)) = decode(Protocol::ArtNet, &b[..207]) else {
            panic!("legacy reply rejected");
        };
        assert_eq!(v.ip(), [2, 0, 0, 7]);
        assert_eq!(v.port(), 6454);
        assert_eq!(v.short_name(), Some("node"));
        assert_eq!(v.mac(), [1, 2, 3, 4, 5, 6]);
        assert_eq!(v.bind_index(), None);
        assert_eq!(v.refresh_rate(), None);
        assert_eq!(
            v.output_port_address(1).map(artnet::PortAddress::raw),
            Some(0x0124)
        );
        assert_eq!(v.to_reply().bind_index, 0);
        assert_eq!(
            decode(Protocol::ArtNet, &b[..206]),
            Err(DecodeError::TooShort)
        );
    }

    #[test]
    fn sacn_rejects_inconsistent_lengths() {
        let mut b = [0u8; 200];
        let h = sacn::DataHeader {
            cid: [1; 16],
            source_name: "src",
            priority: 100,
            sync_universe: 0,
            sequence: 0,
            options: 0,
            universe: 1,
            slot_count: 3,
        };
        let n = sacn::write_data(&mut b, &h, &[1, 2, 3]).unwrap();
        assert!(decode(Protocol::Sacn, &b[..n]).is_ok());
        // Trailing garbage after the root PDU is ignored.
        assert!(decode(Protocol::Sacn, &b[..n + 5]).is_ok());
        assert_eq!(
            decode(Protocol::Sacn, &b[..n - 1]),
            Err(DecodeError::Malformed)
        );
        let mut bad = b;
        bad[124] = 5; // property count disagrees with PDU length
        assert_eq!(
            decode(Protocol::Sacn, &bad[..n]),
            Err(DecodeError::Malformed)
        );
        let mut bad = b;
        bad[125] = 0xDD; // per-address priority start code
        assert_eq!(
            decode(Protocol::Sacn, &bad[..n]),
            Err(DecodeError::Unsupported)
        );
        let mut bad = b;
        bad[4] = b'X';
        assert_eq!(
            decode(Protocol::Sacn, &bad[..n]),
            Err(DecodeError::WrongProtocol(Protocol::Sacn))
        );
        let mut bad = b;
        bad[16] = 0x60; // flags nibble
        assert_eq!(
            decode(Protocol::Sacn, &bad[..n]),
            Err(DecodeError::Malformed)
        );
    }

    #[test]
    fn ddp_errors() {
        let mut b = [0u8; 20];
        let h = ddp::Header {
            flags: 0,
            sequence: 1,
            data_type: 0x0B,
            id: 1,
            offset: 0,
            length: 0,
            timecode: None,
        };
        let n = ddp::write_packet(&mut b, &h, &[1, 2, 3]).unwrap();
        assert!(decode(Protocol::Ddp, &b[..n]).is_ok());
        assert_eq!(
            decode(Protocol::Ddp, &b[..n - 1]),
            Err(DecodeError::Malformed)
        );
        assert_eq!(decode(Protocol::Ddp, &b[..9]), Err(DecodeError::TooShort));
        let mut bad = b;
        bad[0] = 0x80;
        assert_eq!(
            decode(Protocol::Ddp, &bad[..n]),
            Err(DecodeError::WrongProtocol(Protocol::Ddp))
        );
        bad[0] = 0x42; // query
        assert_eq!(
            decode(Protocol::Ddp, &bad[..n]),
            Err(DecodeError::Unsupported)
        );
    }
}
