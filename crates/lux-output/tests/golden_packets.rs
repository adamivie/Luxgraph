//! Golden packets: byte-exact expectations for every M0 packet type (errata M0 tests, 04 §17.2).
//!
//! Expected bytes are written out field by field from the published layouts:
//! * Art-Net 4 specification (ProtVer 14): ArtDmx, ArtSync, ArtPoll, ArtPollReply. Cross-checked
//!   against Wireshark's `packet-artnet.c` dissector (OpCode LE, ProtVer/Length BE,
//!   ArtPollReply `Port`/`EstaMan` LE, no ProtVer in ArtPollReply).
//! * ANSI E1.31-2018: data packet (root/framing/DMP), synchronization packet. Cross-checked
//!   against Wireshark's `packet-acn.c` (sync: sequence, sync address, 2 reserved bytes).
//! * 3waylabs DDP specification: 10/14-byte header, `V V x T S R Q P` flags, MSB-first fields.

use lux_core::time::{FrameIndex, MonoNs};
use lux_output::decode::{Decoded, Protocol, decode};
use lux_output::encode::{
    ArtNetEncoder, DdpEncoder, EncoderKind, SacnEncoder, SendCtx, SeqState, artnet, ddp, sacn,
};
use lux_output::plan::{PacketPlan, packet_flags};

const ARTNET_ID: [u8; 8] = [0x41, 0x72, 0x74, 0x2D, 0x4E, 0x65, 0x74, 0x00];
const ACN_ID: [u8; 12] = [
    0x41, 0x53, 0x43, 0x2D, 0x45, 0x31, 0x2E, 0x31, 0x37, 0x00, 0x00, 0x00,
];
const CID: [u8; 16] = [
    0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF,
];

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

fn source_name_field(name: &str) -> [u8; 64] {
    let mut f = [0u8; 64];
    f[..name.len()].copy_from_slice(name.as_bytes());
    f
}

#[test]
fn artdmx() {
    let mut b = [0u8; 530];
    let port = artnet::PortAddress::new(1, 2, 3).unwrap(); // 0x0123
    let n = artnet::write_dmx(&mut b, 5, 0, port, &[0xFF, 0x80, 0x00, 0x10]).unwrap();
    let want = cat(&[
        &ARTNET_ID,
        &[0x00, 0x50],             // OpDmx, little-endian
        &[0x00, 0x0E],             // ProtVerHi, ProtVerLo = 14
        &[0x05],                   // Sequence
        &[0x00],                   // Physical
        &[0x23],                   // SubUni
        &[0x01],                   // Net
        &[0x00, 0x04],             // Length, big-endian
        &[0xFF, 0x80, 0x00, 0x10], // Data
    ]);
    assert_eq!(&b[..n], &want[..]);
}

#[test]
fn artdmx_full_universe_is_530_bytes() {
    let mut b = [0u8; 530];
    let n = artnet::write_dmx(&mut b, 0, 0, artnet::PortAddress::default(), &[7; 512]).unwrap();
    assert_eq!(n, 530);
    assert_eq!(&b[16..18], &[0x02, 0x00]);
}

#[test]
fn artsync() {
    let mut b = [0u8; 14];
    assert_eq!(artnet::write_sync(&mut b), Ok(14));
    let want = cat(&[&ARTNET_ID, &[0x00, 0x52, 0x00, 0x0E, 0x00, 0x00]]);
    assert_eq!(&b[..], &want[..]);
}

#[test]
fn artpoll() {
    let mut b = [0u8; 22];
    assert_eq!(artnet::ArtPoll::default().encode(&mut b), Ok(22));
    let want = cat(&[
        &ARTNET_ID,
        &[0x00, 0x20], // OpPoll
        &[0x00, 0x0E], // ProtVer 14
        &[0x02],       // Flags: reply on change
        &[0x10],       // DiagPriority DpLow
        &[0x00, 0x00], // TargetPortAddressTop
        &[0x00, 0x00], // TargetPortAddressBottom
        &[0x00, 0x00], // EstaMan (Hi, Lo)
        &[0x00, 0xFF], // Oem (Hi, Lo) = OemUnknown
    ]);
    assert_eq!(&b[..], &want[..]);
}

#[test]
fn artpollreply() {
    let mut r = artnet::ArtPollReply {
        ip: [10, 0, 0, 42],
        vers_info: 0x0102,
        net_switch: 0x01,
        sub_switch: 0x02,
        oem: 0x1234,
        status1: 0xD0,
        esta_man: 0x7FF0,
        num_ports: 2,
        port_types: [0x80, 0x80, 0, 0],
        good_output_a: [0x80, 0, 0, 0],
        sw_out: [0x03, 0x04, 0, 0],
        style: artnet::style::VISUAL,
        mac: [0x02, 0x00, 0x00, 0xAB, 0xCD, 0xEF],
        bind_ip: [10, 0, 0, 42],
        bind_index: 1,
        status2: 0x08,
        refresh_rate: 0x0190,
        ..Default::default()
    };
    artnet::set_name(&mut r.short_name, "lux-recv");
    artnet::set_name(&mut r.long_name, "LuxGraph virtual receiver");
    artnet::set_name(&mut r.node_report, "#0001 [0000] ok");
    let mut b = [0xEEu8; 239];
    assert_eq!(r.encode(&mut b), Ok(239));

    let mut short = [0u8; 18];
    short[..8].copy_from_slice(b"lux-recv");
    let mut long = [0u8; 64];
    long[..25].copy_from_slice(b"LuxGraph virtual receiver");
    let mut report = [0u8; 64];
    report[..15].copy_from_slice(b"#0001 [0000] ok");
    let want = cat(&[
        &ARTNET_ID,
        &[0x00, 0x21],                         // 8  OpPollReply
        &[10, 0, 0, 42],                       // 10 IP
        &[0x36, 0x19],                         // 14 Port 0x1936, little-endian
        &[0x01, 0x02],                         // 16 VersInfoH, VersInfoL
        &[0x01],                               // 18 NetSwitch
        &[0x02],                               // 19 SubSwitch
        &[0x12, 0x34],                         // 20 OemHi, OemLo
        &[0x00],                               // 22 UbeaVersion
        &[0xD0],                               // 23 Status1
        &[0xF0, 0x7F],                         // 24 EstaManLo, EstaManHi
        &short,                                // 26 PortName
        &long,                                 // 44 LongName
        &report,                               // 108 NodeReport
        &[0x00, 0x02],                         // 172 NumPortsHi, Lo
        &[0x80, 0x80, 0, 0],                   // 174 PortTypes
        &[0, 0, 0, 0],                         // 178 GoodInput
        &[0x80, 0, 0, 0],                      // 182 GoodOutputA
        &[0, 0, 0, 0],                         // 186 SwIn
        &[0x03, 0x04, 0, 0],                   // 190 SwOut
        &[0x00, 0x00, 0x00],                   // 194 AcnPriority, SwMacro, SwRemote
        &[0x00, 0x00, 0x00],                   // 197 Spare
        &[0x06],                               // 200 Style StVisual
        &[0x02, 0x00, 0x00, 0xAB, 0xCD, 0xEF], // 201 MAC
        &[10, 0, 0, 42],                       // 207 BindIp
        &[0x01],                               // 211 BindIndex
        &[0x08],                               // 212 Status2
        &[0, 0, 0, 0],                         // 213 GoodOutputB
        &[0x00],                               // 217 Status3
        &[0; 6],                               // 218 DefaultRespUID
        &[0x00, 0x00],                         // 224 User
        &[0x01, 0x90],                         // 226 RefreshRate = 400 Hz
        &[0x00],                               // 228 BackgroundQueuePolicy
        &[0; 10],                              // 229 Filler
    ]);
    assert_eq!(want.len(), 239);
    assert_eq!(&b[..], &want[..]);
    let Ok(Decoded::ArtPollReply(v)) = decode(Protocol::ArtNet, &b) else {
        panic!("decode failed");
    };
    assert_eq!(v.to_reply(), r);
    assert_eq!(
        v.output_port_address(1).map(artnet::PortAddress::raw),
        Some(0x0124)
    );
}

fn sacn_header(name: &str, slot_count: u16) -> sacn::DataHeader<'_> {
    sacn::DataHeader {
        cid: CID,
        source_name: name,
        priority: 100,
        sync_universe: 7962,
        sequence: 0x2A,
        options: sacn::options::FORCE_SYNCHRONIZATION,
        universe: 1,
        slot_count,
    }
}

#[test]
fn sacn_data_small() {
    let mut b = [0u8; 638];
    let n = sacn::write_data(&mut b, &sacn_header("LuxGraph", 0), &[0xFF, 0x80, 0x01]).unwrap();
    let name = source_name_field("LuxGraph");
    let want = cat(&[
        // Root layer
        &[0x00, 0x10], // Preamble Size
        &[0x00, 0x00], // Post-amble Size
        &ACN_ID,
        &[0x70, 0x71],             // Flags & Length: 129 - 16 = 113
        &[0x00, 0x00, 0x00, 0x04], // VECTOR_ROOT_E131_DATA
        &CID,
        // Framing layer
        &[0x70, 0x5B],             // Flags & Length: 129 - 38 = 91
        &[0x00, 0x00, 0x00, 0x02], // VECTOR_E131_DATA_PACKET
        &name,                     // Source Name
        &[0x64],                   // Priority 100
        &[0x1F, 0x1A],             // Synchronization Address 7962
        &[0x2A],                   // Sequence Number
        &[0x20],                   // Options: Force_Synchronization
        &[0x00, 0x01],             // Universe 1
        // DMP layer
        &[0x70, 0x0E],       // Flags & Length: 129 - 115 = 14
        &[0x02],             // VECTOR_DMP_SET_PROPERTY
        &[0xA1],             // Address Type & Data Type
        &[0x00, 0x00],       // First Property Address
        &[0x00, 0x01],       // Address Increment
        &[0x00, 0x04],       // Property value count = 1 + 3
        &[0x00],             // START Code
        &[0xFF, 0x80, 0x01], // Slots
    ]);
    assert_eq!(n, 129);
    assert_eq!(&b[..n], &want[..]);
}

#[test]
fn sacn_data_full_universe_is_638_bytes() {
    let mut b = [0u8; 638];
    let n = sacn::write_data(&mut b, &sacn_header("x", 0), &[0; 512]).unwrap();
    assert_eq!(n, 638);
    assert_eq!(&b[16..18], &[0x72, 0x6E]); // 622
    assert_eq!(&b[38..40], &[0x72, 0x58]); // 600
    assert_eq!(&b[115..117], &[0x72, 0x0B]); // 523
    assert_eq!(&b[123..125], &[0x02, 0x01]); // 513
}

#[test]
fn sacn_sync() {
    let mut b = [0u8; 49];
    assert_eq!(sacn::write_sync(&mut b, &CID, 0x07, 7962), Ok(49));
    let want = cat(&[
        &[0x00, 0x10, 0x00, 0x00],
        &ACN_ID,
        &[0x70, 0x21],             // Flags & Length: 33
        &[0x00, 0x00, 0x00, 0x08], // VECTOR_ROOT_E131_EXTENDED
        &CID,
        &[0x70, 0x0B],             // Flags & Length: 11
        &[0x00, 0x00, 0x00, 0x01], // VECTOR_E131_EXTENDED_SYNCHRONIZATION
        &[0x07],                   // Sequence Number
        &[0x1F, 0x1A],             // Synchronization Address
        &[0x00, 0x00],             // Reserved
    ]);
    assert_eq!(&b[..], &want[..]);
}

#[test]
fn ddp_push_packet() {
    let mut b = [0u8; 32];
    let h = ddp::Header {
        flags: ddp::flags::PUSH,
        sequence: 3,
        data_type: ddp::data_type(ddp::PixelType::Rgb, 8).unwrap(),
        id: ddp::id::DEFAULT,
        offset: 1440,
        length: 0,
        timecode: None,
    };
    let n = ddp::write_packet(&mut b, &h, &[1, 2, 3, 4, 5, 6]).unwrap();
    let want = [
        0x41, // flags: version 1, push
        0x03, // sequence
        0x0B, // data type: RGB, 8 bits per element
        0x01, // id: default output device
        0x00, 0x00, 0x05, 0xA0, // offset 1440
        0x00, 0x06, // length 6
        1, 2, 3, 4, 5, 6,
    ];
    assert_eq!(&b[..n], &want[..]);
}

#[test]
fn ddp_timecode_packet() {
    let mut b = [0u8; 32];
    let h = ddp::Header {
        flags: ddp::flags::PUSH,
        sequence: 0,
        data_type: ddp::data_type(ddp::PixelType::Rgbw, 8).unwrap(),
        id: 1,
        offset: 0,
        length: 0,
        timecode: Some(0x0001_8000), // 1.5 s
    };
    let n = ddp::write_packet(&mut b, &h, &[9, 9, 9, 9]).unwrap();
    let want = [
        0x51, 0x00, 0x1B, 0x01, 0, 0, 0, 0, 0x00, 0x04, 0x00, 0x01, 0x80, 0x00, 9, 9, 9, 9,
    ];
    assert_eq!(&b[..n], &want[..]);
}

fn ctx(terminating: bool) -> SendCtx {
    SendCtx {
        frame: FrameIndex(1),
        now: MonoNs(0),
        terminating,
    }
}

/// The template + patch path the Output thread uses produces the same bytes as the standalone
/// writers.
#[test]
fn encoder_templates_match_writers() {
    let pkt = PacketPlan {
        hdr: 0..0,
        payload: 0..4,
        seq_slot: 1,
        universe: 0x0123,
        flags: 0,
    };
    // Art-Net
    let enc = EncoderKind::ArtNet(ArtNetEncoder {
        sequence: true,
        sync: true,
    });
    let mut hdr = [0u8; 18];
    enc.write_header_template(&pkt, 4, &mut hdr).unwrap();
    let mut seq = SeqState::new(2);
    enc.patch(&mut hdr, &pkt, &mut seq, &ctx(false));
    let mut want = [0u8; 22];
    artnet::write_dmx(
        &mut want,
        1,
        0,
        artnet::PortAddress::from_raw(0x0123).unwrap(),
        &[0; 4],
    )
    .unwrap();
    assert_eq!(&hdr[..], &want[..18]);
    assert_eq!(seq.per_slot[..], [0, 1]);

    // sACN
    let enc = EncoderKind::Sacn(SacnEncoder {
        cid: uuid::Uuid::from_bytes(CID),
        source_name: "LuxGraph".into(),
        priority: 100,
        sync_universe: 7962,
        preview: false,
    });
    let pkt = PacketPlan { universe: 1, ..pkt };
    let mut hdr = [0u8; 126];
    enc.write_header_template(&pkt, 3, &mut hdr).unwrap();
    let mut seq = SeqState::new(2);
    seq.per_slot[1] = 0x29;
    enc.patch(&mut hdr, &pkt, &mut seq, &ctx(false));
    let mut want = [0u8; 129];
    sacn::write_data(&mut want, &sacn_header("LuxGraph", 0), &[0, 0, 0]).unwrap();
    assert_eq!(&hdr[..], &want[..126]);
    enc.patch(&mut hdr, &pkt, &mut seq, &ctx(true));
    assert_eq!((hdr[111], hdr[112]), (0x2B, 0x60));
    let mut sync = enc.sync_template().unwrap();
    let mut sync_seq = 6u8;
    enc.patch_sync(&mut sync, &mut sync_seq);
    let mut want = [0u8; 49];
    sacn::write_sync(&mut want, &CID, 7, 7962).unwrap();
    assert_eq!(&sync[..], &want[..]);

    // DDP
    let enc = EncoderKind::Ddp(DdpEncoder {
        max_payload: 1440,
        data_type: 0x0B,
        dest_id: 1,
    });
    let pkt = PacketPlan {
        payload: 1440..1446,
        flags: packet_flags::LAST_OF_FRAME,
        seq_slot: 0,
        ..pkt
    };
    let mut hdr = [0u8; 10];
    enc.write_header_template(&pkt, 6, &mut hdr).unwrap();
    let mut seq = SeqState::new(1);
    seq.per_slot[0] = 2;
    enc.patch(&mut hdr, &pkt, &mut seq, &ctx(false));
    assert_eq!(
        hdr,
        [0x41, 0x03, 0x0B, 0x01, 0x00, 0x00, 0x05, 0xA0, 0x00, 0x06]
    );
}
