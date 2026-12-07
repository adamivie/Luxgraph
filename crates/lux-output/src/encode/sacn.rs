//! sACN packet layouts per ANSI E1.31-2018 (04 §8.3).
//!
//! All multi-byte fields are big-endian (network order). Each PDU starts with a
//! `Flags & Length` field `0x7000 | len`, where `len` counts from that field to the end of the
//! packet. Writers fill caller-provided buffers and never allocate.

use std::net::Ipv4Addr;

use super::EncodeError;

/// UDP port (ACN-SDT-MULTICAST).
pub const PORT: u16 = 5568;
/// Root layer preamble size.
pub const PREAMBLE_SIZE: u16 = 0x0010;
/// Root layer post-amble size.
pub const POSTAMBLE_SIZE: u16 = 0x0000;
/// ACN packet identifier `"ASC-E1.17\0\0\0"`.
pub const ACN_PACKET_ID: [u8; 12] = *b"ASC-E1.17\0\0\0";

/// Root vector of data packets.
pub const VECTOR_ROOT_E131_DATA: u32 = 0x0000_0004;
/// Root vector of sync and discovery packets.
pub const VECTOR_ROOT_E131_EXTENDED: u32 = 0x0000_0008;
/// Framing vector of data packets.
pub const VECTOR_E131_DATA_PACKET: u32 = 0x0000_0002;
/// Framing vector of synchronization packets.
pub const VECTOR_E131_EXTENDED_SYNCHRONIZATION: u32 = 0x0000_0001;
/// Framing vector of universe discovery packets.
pub const VECTOR_E131_EXTENDED_DISCOVERY: u32 = 0x0000_0002;
/// DMP layer vector.
pub const VECTOR_DMP_SET_PROPERTY: u8 = 0x02;
/// DMP address & data type.
pub const DMP_ADDRESS_DATA_TYPE: u8 = 0xA1;

/// Data packet header length (the DMX slots start here, after the START code).
pub const DATA_HEADER_LEN: usize = 126;
/// Synchronization packet length.
pub const SYNC_LEN: usize = 49;
/// Most DMX slots in one data packet.
pub const MAX_SLOTS: usize = 512;
/// Length of the root layer up to and including the CID.
pub const ROOT_LEN: usize = 38;
/// Length of the source name field (including the terminating NUL).
pub const SOURCE_NAME_LEN: usize = 64;

/// Offset of the framing layer `Sequence Number` (patched per send, 04 §8.8).
pub const DATA_SEQUENCE_OFFSET: usize = 111;
/// Offset of the framing layer `Options` (patched per send, 04 §8.8).
pub const DATA_OPTIONS_OFFSET: usize = 112;
/// Offset of the sync packet `Sequence Number`.
pub const SYNC_SEQUENCE_OFFSET: usize = 44;

/// Lowest data universe.
pub const UNIVERSE_MIN: u16 = 1;
/// Highest data universe.
pub const UNIVERSE_MAX: u16 = 63999;
/// Universe of universe-discovery packets (E131_DISCOVERY_UNIVERSE).
pub const DISCOVERY_UNIVERSE: u16 = 64214;
/// Default priority.
pub const DEFAULT_PRIORITY: u8 = 100;
/// Highest priority.
pub const MAX_PRIORITY: u8 = 200;
/// Packets with the Stream_Terminated bit a source sends when a universe stops (E1.31 §6.2.6).
pub const TERMINATE_COUNT: u8 = 3;

/// Framing layer `Options` bits.
pub mod options {
    /// Preview_Data: for visualisers only, not live output.
    pub const PREVIEW_DATA: u8 = 0x80;
    /// Stream_Terminated: the source stops sending this universe.
    pub const STREAM_TERMINATED: u8 = 0x40;
    /// Force_Synchronization: receivers keep waiting for sync when the sync stream stops if
    /// clear; they fall back to immediate updates if set.
    pub const FORCE_SYNCHRONIZATION: u8 = 0x20;
}

/// Whether `u` is a valid data universe (1..=63999).
#[must_use]
pub const fn is_valid_universe(u: u16) -> bool {
    u >= UNIVERSE_MIN && u <= UNIVERSE_MAX
}

/// IPv4 multicast group of a universe: `239.255.{hi}.{lo}` (E1.31 §9.3.1).
#[must_use]
pub const fn multicast_addr(universe: u16) -> Ipv4Addr {
    let [hi, lo] = universe.to_be_bytes();
    Ipv4Addr::new(239, 255, hi, lo)
}

/// Receiver sequence rule (E1.31 §6.7.2): returns `true` if a packet with sequence `new` should
/// be processed after one with `last`. Packets that are not newer by more than −20 (i.e. the
/// signed difference is in `-19..=0`) are out of order and discarded.
#[must_use]
pub const fn sequence_is_newer(last: u8, new: u8) -> bool {
    let diff = new.wrapping_sub(last) as i8;
    !(diff <= 0 && diff > -20)
}

/// Fields of an E1.31 data packet header.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DataHeader<'a> {
    /// Component identifier (UUID bytes in network order).
    pub cid: [u8; 16],
    /// Source name; truncated to 63 bytes at a UTF-8 boundary.
    pub source_name: &'a str,
    /// Priority (0..=200).
    pub priority: u8,
    /// Synchronization address (0 = not synchronized).
    pub sync_universe: u16,
    /// Sequence number.
    pub sequence: u8,
    /// [`options`] bits.
    pub options: u8,
    /// Universe (1..=63999).
    pub universe: u16,
    /// DMX slot count after the START code (1..=512).
    pub slot_count: u16,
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

/// `0x7000 | len` (Flags = V, H, D set).
#[inline]
const fn flags_len(len: usize) -> [u8; 2] {
    // Callers only pass lengths ≤ 638 (< 0x1000).
    (0x7000 | (len as u16 & 0x0FFF)).to_be_bytes()
}

fn write_root(out: &mut [u8], total: usize, vector: u32, cid: &[u8; 16]) {
    out[0..2].copy_from_slice(&PREAMBLE_SIZE.to_be_bytes());
    out[2..4].copy_from_slice(&POSTAMBLE_SIZE.to_be_bytes());
    out[4..16].copy_from_slice(&ACN_PACKET_ID);
    out[16..18].copy_from_slice(&flags_len(total - 16));
    out[18..22].copy_from_slice(&vector.to_be_bytes());
    out[22..38].copy_from_slice(cid);
}

/// Writes the 126-byte data packet header (root, framing and DMP layers up to and including the
/// START code 0x00). The DMX slots follow at [`DATA_HEADER_LEN`].
///
/// # Errors
/// [`EncodeError::BufferTooSmall`], [`EncodeError::InvalidLength`] (slot count),
/// [`EncodeError::InvalidUniverse`] or [`EncodeError::InvalidPriority`].
pub fn write_data_header(out: &mut [u8], h: &DataHeader<'_>) -> Result<usize, EncodeError> {
    let n = usize::from(h.slot_count);
    if !(1..=MAX_SLOTS).contains(&n) {
        return Err(EncodeError::InvalidLength {
            len: n,
            what: "sACN slot count must be in 1..=512",
        });
    }
    if !is_valid_universe(h.universe) {
        return Err(EncodeError::InvalidUniverse(h.universe));
    }
    if h.sync_universe != 0 && !is_valid_universe(h.sync_universe) {
        return Err(EncodeError::InvalidUniverse(h.sync_universe));
    }
    if h.priority > MAX_PRIORITY {
        return Err(EncodeError::InvalidPriority(h.priority));
    }
    check_len(out, DATA_HEADER_LEN)?;
    let total = DATA_HEADER_LEN + n;
    write_root(out, total, VECTOR_ROOT_E131_DATA, &h.cid);
    // Framing layer.
    out[38..40].copy_from_slice(&flags_len(total - 38));
    out[40..44].copy_from_slice(&VECTOR_E131_DATA_PACKET.to_be_bytes());
    let name = &mut out[44..44 + SOURCE_NAME_LEN];
    name.fill(0);
    let nl = super::truncate_utf8(h.source_name, SOURCE_NAME_LEN - 1);
    name[..nl].copy_from_slice(&h.source_name.as_bytes()[..nl]);
    out[108] = h.priority;
    out[109..111].copy_from_slice(&h.sync_universe.to_be_bytes());
    out[111] = h.sequence;
    out[112] = h.options;
    out[113..115].copy_from_slice(&h.universe.to_be_bytes());
    // DMP layer.
    out[115..117].copy_from_slice(&flags_len(total - 115));
    out[117] = VECTOR_DMP_SET_PROPERTY;
    out[118] = DMP_ADDRESS_DATA_TYPE;
    out[119..121].copy_from_slice(&0u16.to_be_bytes());
    out[121..123].copy_from_slice(&1u16.to_be_bytes());
    out[123..125].copy_from_slice(&(h.slot_count + 1).to_be_bytes());
    out[125] = 0x00; // DMX512-A NULL START code
    Ok(DATA_HEADER_LEN)
}

/// Writes a complete data packet; `h.slot_count` is taken from `data.len()`.
///
/// # Errors
/// As [`write_data_header`].
pub fn write_data(out: &mut [u8], h: &DataHeader<'_>, data: &[u8]) -> Result<usize, EncodeError> {
    let slot_count = u16::try_from(data.len()).map_err(|_| EncodeError::InvalidLength {
        len: data.len(),
        what: "sACN slot count must be in 1..=512",
    })?;
    let hdr = DataHeader { slot_count, ..*h };
    let total = DATA_HEADER_LEN + data.len();
    if data.len() <= MAX_SLOTS {
        check_len(out, total)?;
    }
    write_data_header(out, &hdr)?;
    out[DATA_HEADER_LEN..total].copy_from_slice(data);
    Ok(total)
}

/// Writes a 49-byte universe synchronization packet.
///
/// # Errors
/// [`EncodeError::BufferTooSmall`] or [`EncodeError::InvalidUniverse`].
pub fn write_sync(
    out: &mut [u8],
    cid: &[u8; 16],
    sequence: u8,
    sync_universe: u16,
) -> Result<usize, EncodeError> {
    if !is_valid_universe(sync_universe) {
        return Err(EncodeError::InvalidUniverse(sync_universe));
    }
    check_len(out, SYNC_LEN)?;
    write_root(out, SYNC_LEN, VECTOR_ROOT_E131_EXTENDED, cid);
    out[38..40].copy_from_slice(&flags_len(SYNC_LEN - 38));
    out[40..44].copy_from_slice(&VECTOR_E131_EXTENDED_SYNCHRONIZATION.to_be_bytes());
    out[44] = sequence;
    out[45..47].copy_from_slice(&sync_universe.to_be_bytes());
    out[47..49].copy_from_slice(&[0, 0]);
    Ok(SYNC_LEN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multicast() {
        assert_eq!(multicast_addr(1), Ipv4Addr::new(239, 255, 0, 1));
        assert_eq!(multicast_addr(63999), Ipv4Addr::new(239, 255, 249, 255));
        assert_eq!(
            multicast_addr(DISCOVERY_UNIVERSE),
            Ipv4Addr::new(239, 255, 250, 214)
        );
    }

    #[test]
    fn sequence_window() {
        assert!(sequence_is_newer(10, 11));
        assert!(!sequence_is_newer(10, 10));
        assert!(!sequence_is_newer(10, 9));
        assert!(!sequence_is_newer(10, 250)); // diff -16
        assert!(sequence_is_newer(10, 246)); // diff -20 → accepted
        assert!(sequence_is_newer(255, 0));
        assert!(sequence_is_newer(0, 127));
    }

    #[test]
    fn rejects_bad_fields() {
        let mut b = [0u8; 700];
        let h = DataHeader {
            cid: [0; 16],
            source_name: "x",
            priority: 100,
            sync_universe: 0,
            sequence: 0,
            options: 0,
            universe: 1,
            slot_count: 1,
        };
        assert!(write_data_header(&mut b, &h).is_ok());
        assert_eq!(
            write_data_header(&mut b, &DataHeader { universe: 0, ..h }),
            Err(EncodeError::InvalidUniverse(0))
        );
        assert_eq!(
            write_data_header(
                &mut b,
                &DataHeader {
                    universe: 64000,
                    ..h
                }
            ),
            Err(EncodeError::InvalidUniverse(64000))
        );
        assert_eq!(
            write_data_header(&mut b, &DataHeader { priority: 201, ..h }),
            Err(EncodeError::InvalidPriority(201))
        );
        assert!(write_data_header(&mut b, &DataHeader { slot_count: 0, ..h }).is_err());
        assert!(
            write_data_header(
                &mut b,
                &DataHeader {
                    slot_count: 513,
                    ..h
                }
            )
            .is_err()
        );
        assert!(write_data(&mut b, &h, &[0; 513]).is_err());
        assert!(write_data(&mut b[..130], &h, &[0; 5]).is_err());
        assert!(write_sync(&mut b, &[0; 16], 0, 0).is_err());
        assert!(write_sync(&mut b[..48], &[0; 16], 0, 1).is_err());
    }

    #[test]
    fn long_source_name_truncated() {
        let mut b = [0u8; 200];
        let name = "é".repeat(40); // 80 bytes
        let h = DataHeader {
            cid: [0; 16],
            source_name: &name,
            priority: 100,
            sync_universe: 0,
            sequence: 0,
            options: 0,
            universe: 1,
            slot_count: 1,
        };
        write_data_header(&mut b, &h).unwrap();
        // 31 two-byte chars = 62 bytes, then NUL padding.
        assert_eq!(&b[44..106], &name.as_bytes()[..62]);
        assert!(b[106..108].iter().all(|&x| x == 0));
    }
}
