//! The per-send encoder paths (header patching, sync patching) and the decoders run without
//! heap allocation (RT rules, 01 §19; M0 interfaces §6).

use lux_core::rt::{RtGuardAlloc, RtSection};
use lux_core::time::{FrameIndex, MonoNs};
use lux_output::decode::{Protocol, decode};
use lux_output::encode::{
    ArtNetEncoder, DdpEncoder, EncoderKind, SacnEncoder, SendCtx, SeqState, artnet, sacn,
};
use lux_output::plan::{PacketPlan, packet_flags};

#[global_allocator]
static GLOBAL: RtGuardAlloc = RtGuardAlloc::system();

#[test]
fn patch_and_decode_do_not_allocate() {
    let encoders = [
        EncoderKind::ArtNet(ArtNetEncoder {
            sequence: true,
            sync: true,
        }),
        EncoderKind::Sacn(SacnEncoder {
            cid: uuid::Uuid::from_bytes([3; 16]),
            source_name: "LuxGraph".into(),
            priority: 100,
            sync_universe: 7962,
            preview: false,
        }),
        EncoderKind::Ddp(DdpEncoder {
            max_payload: 1440,
            data_type: 0x0B,
            dest_id: 1,
        }),
    ];
    let pkt = PacketPlan {
        hdr: 0..0,
        payload: 0..510,
        seq_slot: 0,
        universe: 1,
        flags: packet_flags::LAST_OF_FRAME,
    };
    let payload = [0x55u8; 510];
    for enc in &encoders {
        let hl = enc.header_len();
        let mut pkt_buf = vec![0u8; hl + payload.len()];
        enc.write_header_template(&pkt, 510, &mut pkt_buf).unwrap();
        pkt_buf[hl..].copy_from_slice(&payload);
        let mut seq = SeqState::new(1);
        let mut sync = enc.sync_template();
        let mut sync_seq = 0u8;
        let proto = match enc {
            EncoderKind::ArtNet(_) => Protocol::ArtNet,
            EncoderKind::Sacn(_) => Protocol::Sacn,
            _ => Protocol::Ddp,
        };

        let s = RtSection::enter();
        for i in 0..1000u64 {
            let cx = SendCtx {
                frame: FrameIndex(i),
                now: MonoNs(i * 25_000_000),
                terminating: i % 7 == 0,
            };
            enc.patch(&mut pkt_buf[..hl], &pkt, &mut seq, &cx);
            if let Some(sync) = sync.as_deref_mut() {
                enc.patch_sync(sync, &mut sync_seq);
                assert!(decode(proto, sync).is_ok());
            }
            assert!(decode(proto, &pkt_buf).is_ok());
        }
        let mut scratch = [0u8; 600];
        artnet::write_dmx(&mut scratch, 1, 0, artnet::PortAddress::default(), &[1; 64]).unwrap();
        sacn::write_sync(&mut scratch, &[0; 16], 1, 1).unwrap();
        assert_eq!(s.violations(), 0, "{}", enc.name());
    }
}
