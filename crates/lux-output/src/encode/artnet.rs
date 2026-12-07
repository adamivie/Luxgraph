//! Art-Net 4 packet layouts (04 §8.2; Artistic Licence "Art-Net 4 Specification", ProtVer 14).
//!
//! Every writer fills a caller-provided buffer and returns the number of bytes written; none of
//! them allocate. Byte order follows the standard: `OpCode` is little-endian, `ProtVer`,
//! `Length` and the ArtPoll target/ESTA/OEM fields are big-endian, and ArtPollReply's `Port`
//! and `EstaMan` fields are little-endian (`EstaManLo` first).

use super::EncodeError;

/// `"Art-Net\0"` packet identifier.
pub const ID: [u8; 8] = *b"Art-Net\0";
/// Protocol revision written into packets that carry `ProtVer` (Art-Net 4 = 14).
pub const PROT_VER: u16 = 14;
/// UDP port for source and destination (0x1936).
pub const PORT: u16 = 6454;

/// OpPoll.
pub const OP_POLL: u16 = 0x2000;
/// OpPollReply.
pub const OP_POLL_REPLY: u16 = 0x2100;
/// OpDmx (OpOutput).
pub const OP_DMX: u16 = 0x5000;
/// OpSync.
pub const OP_SYNC: u16 = 0x5200;

/// Length of the common prefix `ID + OpCode`.
pub const PREFIX_LEN: usize = 10;
/// ArtDmx header length (data starts here).
pub const DMX_HEADER_LEN: usize = 18;
/// Largest ArtDmx data length.
pub const DMX_MAX_DATA: usize = 512;
/// Smallest ArtDmx data length.
pub const DMX_MIN_DATA: usize = 2;
/// ArtSync length.
pub const SYNC_LEN: usize = 14;
/// Art-Net 4 ArtPoll length (with targeted-mode, ESTA and OEM fields).
pub const POLL_LEN: usize = 22;
/// Legacy ArtPoll length (before targeted mode); receivers must accept it.
pub const POLL_MIN_LEN: usize = 14;
/// Art-Net 4 ArtPollReply length.
pub const POLL_REPLY_LEN: usize = 239;
/// Shortest ArtPollReply a receiver accepts (up to and including `MAC`, 04 §8.2.5).
pub const POLL_REPLY_MIN_LEN: usize = 207;

/// Offset of the ArtDmx `Sequence` byte (the only byte patched per send, 04 §8.8).
pub const DMX_SEQUENCE_OFFSET: usize = 12;

/// ArtPoll `Flags` bits.
pub mod poll_flags {
    /// Send ArtPollReply whenever node conditions change.
    pub const REPLY_ON_CHANGE: u8 = 0x02;
    /// Send diagnostics messages.
    pub const DIAGNOSTICS: u8 = 0x04;
    /// Diagnostics are unicast (else broadcast).
    pub const DIAG_UNICAST: u8 = 0x08;
    /// Disable VLC transmission.
    pub const VLC_DISABLE: u8 = 0x10;
    /// Targeted mode: only nodes within `TargetPortAddressBottom..=Top` reply.
    pub const TARGETED: u8 = 0x20;
}

/// ArtPoll `DiagPriority` "DpLow".
pub const DIAG_PRIORITY_LOW: u8 = 0x10;
/// `OemUnknown`.
pub const OEM_UNKNOWN: u16 = 0x00FF;

/// ArtPollReply `Style` codes.
pub mod style {
    /// A DMX to / from Art-Net device.
    pub const NODE: u8 = 0x00;
    /// A lighting console / controller.
    pub const CONTROLLER: u8 = 0x01;
    /// A media server.
    pub const MEDIA: u8 = 0x02;
    /// A network routing device.
    pub const ROUTE: u8 = 0x03;
    /// A backup device.
    pub const BACKUP: u8 = 0x04;
    /// A configuration or diagnostic tool.
    pub const CONFIG: u8 = 0x05;
    /// A visualiser.
    pub const VISUAL: u8 = 0x06;
}

/// ArtPollReply `PortTypes` bits.
pub mod port_type {
    /// Port can output data from the network.
    pub const OUTPUT: u8 = 0x80;
    /// Port can input onto the network.
    pub const INPUT: u8 = 0x40;
    /// Protocol bits 5..0: DMX512.
    pub const DMX512: u8 = 0x00;
    /// Protocol bits 5..0: Art-Net.
    pub const ARTNET: u8 = 0x05;
}

/// A 15-bit Art-Net Port-Address: `Net(7) << 8 | Sub-Net(4) << 4 | Universe(4)` (04 §8.2.1).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PortAddress(u16);

impl PortAddress {
    /// Largest Port-Address (32767).
    pub const MAX: u16 = 0x7FFF;

    /// From the raw 15-bit value; `None` above 32767.
    #[must_use]
    pub const fn from_raw(raw: u16) -> Option<Self> {
        if raw <= Self::MAX {
            Some(Self(raw))
        } else {
            None
        }
    }

    /// From the `Net:Sub-Net:Universe` triple; `None` if a part is out of range.
    #[must_use]
    pub const fn new(net: u8, sub_net: u8, universe: u8) -> Option<Self> {
        if net > 0x7F || sub_net > 0x0F || universe > 0x0F {
            return None;
        }
        Some(Self(
            ((net as u16) << 8) | ((sub_net as u16) << 4) | universe as u16,
        ))
    }

    /// From ArtDmx `SubUni` and `Net` bytes (bit 7 of `Net` is ignored).
    #[must_use]
    pub const fn from_wire(sub_uni: u8, net: u8) -> Self {
        Self((((net & 0x7F) as u16) << 8) | sub_uni as u16)
    }

    /// Raw 15-bit value.
    #[must_use]
    pub const fn raw(self) -> u16 {
        self.0
    }

    /// Net (bits 14..8).
    #[must_use]
    pub const fn net(self) -> u8 {
        (self.0 >> 8) as u8
    }

    /// Sub-Net (bits 7..4).
    #[must_use]
    pub const fn sub_net(self) -> u8 {
        ((self.0 >> 4) & 0x0F) as u8
    }

    /// Universe (bits 3..0).
    #[must_use]
    pub const fn universe(self) -> u8 {
        (self.0 & 0x0F) as u8
    }

    /// ArtDmx `SubUni` byte (low 8 bits).
    #[must_use]
    pub const fn sub_uni(self) -> u8 {
        (self.0 & 0xFF) as u8
    }
}

impl std::fmt::Display for PortAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}:{}", self.net(), self.sub_net(), self.universe())
    }
}

/// Next ArtDmx sequence number: 1..=255, wrapping 255 → 1 (0 means "disabled" and is skipped).
#[inline]
#[must_use]
pub const fn next_sequence(seq: u8) -> u8 {
    if seq == u8::MAX { 1 } else { seq + 1 }
}

fn check_len(out: &[u8], need: usize) -> Result<(), EncodeError> {
    if out.len() < need {
        Err(EncodeError::BufferTooSmall {
            need,
            have: out.len(),
        })
    } else {
        Ok(())
    }
}

fn write_prefix(out: &mut [u8], opcode: u16) {
    out[..8].copy_from_slice(&ID);
    out[8..10].copy_from_slice(&opcode.to_le_bytes());
}

/// Writes an 18-byte ArtDmx header for `data_len` data bytes.
///
/// `data_len` must be even and within 2..=512 (the standard requires an even length; callers pad
/// odd channel counts with a zero byte). `sequence` 0 disables sequencing.
///
/// # Errors
/// [`EncodeError::BufferTooSmall`] or [`EncodeError::InvalidLength`].
pub fn write_dmx_header(
    out: &mut [u8],
    sequence: u8,
    physical: u8,
    port: PortAddress,
    data_len: usize,
) -> Result<usize, EncodeError> {
    if !(DMX_MIN_DATA..=DMX_MAX_DATA).contains(&data_len) || !data_len.is_multiple_of(2) {
        return Err(EncodeError::InvalidLength {
            len: data_len,
            what: "ArtDmx data must be an even length in 2..=512",
        });
    }
    check_len(out, DMX_HEADER_LEN)?;
    write_prefix(out, OP_DMX);
    out[10..12].copy_from_slice(&PROT_VER.to_be_bytes());
    out[12] = sequence;
    out[13] = physical;
    out[14] = port.sub_uni();
    out[15] = port.net();
    // `data_len` ≤ 512 was checked above.
    out[16..18].copy_from_slice(&(data_len as u16).to_be_bytes());
    Ok(DMX_HEADER_LEN)
}

/// Writes a complete ArtDmx packet. Odd-length `data` is padded with one zero byte; data shorter
/// than 2 bytes is padded to 2.
///
/// # Errors
/// [`EncodeError::BufferTooSmall`] or [`EncodeError::InvalidLength`] (more than 512 bytes).
pub fn write_dmx(
    out: &mut [u8],
    sequence: u8,
    physical: u8,
    port: PortAddress,
    data: &[u8],
) -> Result<usize, EncodeError> {
    let padded = data.len().max(DMX_MIN_DATA).next_multiple_of(2);
    let total = DMX_HEADER_LEN + padded;
    if data.len() <= DMX_MAX_DATA {
        check_len(out, total)?;
    }
    write_dmx_header(out, sequence, physical, port, padded)?;
    out[DMX_HEADER_LEN..DMX_HEADER_LEN + data.len()].copy_from_slice(data);
    out[DMX_HEADER_LEN + data.len()..total].fill(0);
    Ok(total)
}

/// Writes a 14-byte ArtSync packet (Aux1 = Aux2 = 0).
///
/// # Errors
/// [`EncodeError::BufferTooSmall`].
pub fn write_sync(out: &mut [u8]) -> Result<usize, EncodeError> {
    check_len(out, SYNC_LEN)?;
    write_prefix(out, OP_SYNC);
    out[10..12].copy_from_slice(&PROT_VER.to_be_bytes());
    out[12] = 0;
    out[13] = 0;
    Ok(SYNC_LEN)
}

/// An ArtPoll packet (OpCode 0x2000, 04 §8.2.4).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ArtPoll {
    /// Protocol version (encoding always writes [`PROT_VER`]; decoding reports the sender's).
    pub prot_ver: u16,
    /// [`poll_flags`].
    pub flags: u8,
    /// Lowest diagnostics priority to send.
    pub diag_priority: u8,
    /// Targeted mode upper bound (inclusive).
    pub target_top: u16,
    /// Targeted mode lower bound (inclusive).
    pub target_bottom: u16,
    /// ESTA manufacturer code of the poller.
    pub esta_man: u16,
    /// OEM code of the poller.
    pub oem: u16,
}

impl Default for ArtPoll {
    /// The poll LuxGraph sends: reply on change, no diagnostics, not targeted, OEM unknown.
    fn default() -> Self {
        Self {
            prot_ver: PROT_VER,
            flags: poll_flags::REPLY_ON_CHANGE,
            diag_priority: DIAG_PRIORITY_LOW,
            target_top: 0,
            target_bottom: 0,
            esta_man: 0,
            oem: OEM_UNKNOWN,
        }
    }
}

impl ArtPoll {
    /// Writes the 22-byte Art-Net 4 ArtPoll.
    ///
    /// # Errors
    /// [`EncodeError::BufferTooSmall`].
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, EncodeError> {
        check_len(out, POLL_LEN)?;
        write_prefix(out, OP_POLL);
        out[10..12].copy_from_slice(&PROT_VER.to_be_bytes());
        out[12] = self.flags;
        out[13] = self.diag_priority;
        out[14..16].copy_from_slice(&self.target_top.to_be_bytes());
        out[16..18].copy_from_slice(&self.target_bottom.to_be_bytes());
        out[18..20].copy_from_slice(&self.esta_man.to_be_bytes());
        out[20..22].copy_from_slice(&self.oem.to_be_bytes());
        Ok(POLL_LEN)
    }
}

/// An ArtPollReply (OpCode 0x2100, 04 §8.2.5), owned and fixed-size (no heap).
///
/// Decoding returns the borrowed [`crate::decode::ArtPollReplyView`]; use
/// [`crate::decode::ArtPollReplyView::to_reply`] to obtain this type.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ArtPollReply {
    /// Node IPv4 address.
    pub ip: [u8; 4],
    /// UDP port (always 0x1936).
    pub port: u16,
    /// Firmware revision.
    pub vers_info: u16,
    /// Bits 14..8 of the port-address.
    pub net_switch: u8,
    /// Bits 7..4 of the port-address.
    pub sub_switch: u8,
    /// OEM code.
    pub oem: u16,
    /// UBEA version (0 = none).
    pub ubea_version: u8,
    /// Status1.
    pub status1: u8,
    /// ESTA manufacturer code.
    pub esta_man: u16,
    /// Short name (NUL-terminated).
    pub short_name: [u8; 18],
    /// Long name (NUL-terminated).
    pub long_name: [u8; 64],
    /// Node report (NUL-terminated).
    pub node_report: [u8; 64],
    /// Number of input or output ports (≤ 4).
    pub num_ports: u16,
    /// [`port_type`] per port.
    pub port_types: [u8; 4],
    /// Input status per port.
    pub good_input: [u8; 4],
    /// Output status A per port.
    pub good_output_a: [u8; 4],
    /// Input universe (low nibble) per port.
    pub sw_in: [u8; 4],
    /// Output universe (low nibble) per port.
    pub sw_out: [u8; 4],
    /// sACN priority (was SwVideo).
    pub acn_priority: u8,
    /// Macro key inputs.
    pub sw_macro: u8,
    /// Remote trigger inputs.
    pub sw_remote: u8,
    /// [`style`] code.
    pub style: u8,
    /// MAC address, high byte first.
    pub mac: [u8; 6],
    /// Root device IP of a multi-bind node.
    pub bind_ip: [u8; 4],
    /// Bind index (1 = root).
    pub bind_index: u8,
    /// Status2.
    pub status2: u8,
    /// Output status B per port.
    pub good_output_b: [u8; 4],
    /// Status3.
    pub status3: u8,
    /// RDMnet / LLRP default responder UID.
    pub default_resp_uid: [u8; 6],
    /// User data.
    pub user: u16,
    /// Max refresh rate in Hz (0 = 44 Hz DMX512).
    pub refresh_rate: u16,
    /// Background queue policy (valid when Status3 bit 1 is set).
    pub background_queue_policy: u8,
}

impl Default for ArtPollReply {
    fn default() -> Self {
        Self {
            ip: [0; 4],
            port: PORT,
            vers_info: 0,
            net_switch: 0,
            sub_switch: 0,
            oem: OEM_UNKNOWN,
            ubea_version: 0,
            status1: 0,
            esta_man: 0,
            short_name: [0; 18],
            long_name: [0; 64],
            node_report: [0; 64],
            num_ports: 0,
            port_types: [0; 4],
            good_input: [0; 4],
            good_output_a: [0; 4],
            sw_in: [0; 4],
            sw_out: [0; 4],
            acn_priority: 0,
            sw_macro: 0,
            sw_remote: 0,
            style: style::NODE,
            mac: [0; 6],
            bind_ip: [0; 4],
            bind_index: 0,
            status2: 0,
            good_output_b: [0; 4],
            status3: 0,
            default_resp_uid: [0; 6],
            user: 0,
            refresh_rate: 0,
            background_queue_policy: 0,
        }
    }
}

/// Copies `s` into a NUL-terminated fixed field, truncating at a UTF-8 boundary so that at least
/// one NUL remains.
pub fn set_name<const N: usize>(field: &mut [u8; N], s: &str) {
    let n = super::truncate_utf8(s, N.saturating_sub(1));
    field.fill(0);
    field[..n].copy_from_slice(&s.as_bytes()[..n]);
}

/// Text of a NUL-terminated field up to the first NUL (`None` if not UTF-8).
#[must_use]
pub fn name_str(field: &[u8]) -> Option<&str> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    std::str::from_utf8(&field[..end]).ok()
}

impl ArtPollReply {
    /// Output Port-Address of port `i` (0..4): `NetSwitch:SubSwitch:SwOut[i]`.
    #[must_use]
    pub fn output_port_address(&self, i: usize) -> Option<PortAddress> {
        let sw = *self.sw_out.get(i)?;
        PortAddress::new(self.net_switch & 0x7F, self.sub_switch & 0x0F, sw & 0x0F)
    }

    /// Writes the 239-byte Art-Net 4 ArtPollReply.
    ///
    /// # Errors
    /// [`EncodeError::BufferTooSmall`].
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, EncodeError> {
        check_len(out, POLL_REPLY_LEN)?;
        let out = &mut out[..POLL_REPLY_LEN];
        out.fill(0);
        write_prefix(out, OP_POLL_REPLY);
        out[10..14].copy_from_slice(&self.ip);
        out[14..16].copy_from_slice(&self.port.to_le_bytes());
        out[16..18].copy_from_slice(&self.vers_info.to_be_bytes());
        out[18] = self.net_switch;
        out[19] = self.sub_switch;
        out[20..22].copy_from_slice(&self.oem.to_be_bytes());
        out[22] = self.ubea_version;
        out[23] = self.status1;
        out[24..26].copy_from_slice(&self.esta_man.to_le_bytes());
        out[26..44].copy_from_slice(&self.short_name);
        out[44..108].copy_from_slice(&self.long_name);
        out[108..172].copy_from_slice(&self.node_report);
        out[172..174].copy_from_slice(&self.num_ports.to_be_bytes());
        out[174..178].copy_from_slice(&self.port_types);
        out[178..182].copy_from_slice(&self.good_input);
        out[182..186].copy_from_slice(&self.good_output_a);
        out[186..190].copy_from_slice(&self.sw_in);
        out[190..194].copy_from_slice(&self.sw_out);
        out[194] = self.acn_priority;
        out[195] = self.sw_macro;
        out[196] = self.sw_remote;
        // 197..200 spare
        out[200] = self.style;
        out[201..207].copy_from_slice(&self.mac);
        out[207..211].copy_from_slice(&self.bind_ip);
        out[211] = self.bind_index;
        out[212] = self.status2;
        out[213..217].copy_from_slice(&self.good_output_b);
        out[217] = self.status3;
        out[218..224].copy_from_slice(&self.default_resp_uid);
        out[224..226].copy_from_slice(&self.user.to_be_bytes());
        out[226..228].copy_from_slice(&self.refresh_rate.to_be_bytes());
        out[228] = self.background_queue_policy;
        // 229..239 filler
        Ok(POLL_REPLY_LEN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_address_parts() {
        let p = PortAddress::new(0x12, 0x3, 0x4).unwrap();
        assert_eq!(p.raw(), 0x1234);
        assert_eq!((p.net(), p.sub_net(), p.universe()), (0x12, 3, 4));
        assert_eq!(p.sub_uni(), 0x34);
        assert_eq!(PortAddress::from_wire(0x34, 0x92), p, "Net bit 7 ignored");
        assert_eq!(p.to_string(), "18:3:4");
        assert!(PortAddress::new(0x80, 0, 0).is_none());
        assert!(PortAddress::new(0, 0x10, 0).is_none());
        assert!(PortAddress::from_raw(0x8000).is_none());
        assert_eq!(
            PortAddress::from_raw(0x7FFF).map(PortAddress::raw),
            Some(0x7FFF)
        );
    }

    #[test]
    fn sequence_skips_zero() {
        assert_eq!(next_sequence(0), 1);
        assert_eq!(next_sequence(1), 2);
        assert_eq!(next_sequence(254), 255);
        assert_eq!(next_sequence(255), 1);
    }

    #[test]
    fn dmx_rejects_bad_lengths() {
        let mut b = [0u8; 600];
        let p = PortAddress::default();
        assert!(write_dmx_header(&mut b, 0, 0, p, 0).is_err());
        assert!(write_dmx_header(&mut b, 0, 0, p, 3).is_err());
        assert!(write_dmx_header(&mut b, 0, 0, p, 514).is_err());
        assert!(write_dmx(&mut b, 0, 0, p, &[0; 513]).is_err());
        assert_eq!(
            write_dmx_header(&mut b[..17], 0, 0, p, 2),
            Err(EncodeError::BufferTooSmall { need: 18, have: 17 })
        );
        assert_eq!(write_dmx(&mut b, 0, 0, p, &[7]), Ok(20));
        assert_eq!(&b[16..20], &[0, 2, 7, 0]);
    }

    #[test]
    fn names() {
        let mut f = [0xAAu8; 18];
        set_name(&mut f, "LuxGraph virtual receiver");
        assert_eq!(f[17], 0);
        assert_eq!(name_str(&f), Some("LuxGraph virtual "));
        // multi-byte char not split
        let mut g = [0u8; 4];
        set_name(&mut g, "aé€");
        assert_eq!(name_str(&g), Some("aé"));
    }
}
