//! Encoder → decoder round trips and decoder robustness (04 §17.3, errata M0 "decoder
//! round-trips").

use lux_output::decode::{DecodeError, Decoded, Protocol, decode};
use lux_output::encode::{artnet, ddp, sacn};
use proptest::prelude::*;

fn arb_name() -> impl Strategy<Value = String> {
    // Printable ASCII and multi-byte characters; NULs would end the field early.
    "[a-zA-Z0-9 _éß€-]{0,80}"
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn artdmx_roundtrip(
        raw in 0u16..=0x7FFF,
        sequence in any::<u8>(),
        physical in any::<u8>(),
        data in proptest::collection::vec(any::<u8>(), 0..=512),
    ) {
        let mut b = [0u8; 530];
        let port = artnet::PortAddress::from_raw(raw).unwrap();
        let n = artnet::write_dmx(&mut b, sequence, physical, port, &data).unwrap();
        let padded = data.len().max(2).next_multiple_of(2);
        prop_assert_eq!(n, 18 + padded);
        match decode(Protocol::ArtNet, &b[..n]) {
            Ok(Decoded::ArtDmx { universe, sequence: s, physical: ph, data: d }) => {
                prop_assert_eq!(universe, raw);
                prop_assert_eq!(s, sequence);
                prop_assert_eq!(ph, physical);
                prop_assert_eq!(d.len(), padded);
                prop_assert_eq!(&d[..data.len()], &data[..]);
                prop_assert!(d[data.len()..].iter().all(|&x| x == 0));
            }
            other => prop_assert!(false, "unexpected {:?}", other),
        }
    }

    #[test]
    fn artpoll_roundtrip(
        flags in any::<u8>(), diag in any::<u8>(), top in any::<u16>(), bottom in any::<u16>(),
        esta in any::<u16>(), oem in any::<u16>(),
    ) {
        let poll = artnet::ArtPoll {
            prot_ver: artnet::PROT_VER,
            flags,
            diag_priority: diag,
            target_top: top,
            target_bottom: bottom,
            esta_man: esta,
            oem,
        };
        let mut b = [0u8; 22];
        poll.encode(&mut b).unwrap();
        prop_assert_eq!(decode(Protocol::ArtNet, &b), Ok(Decoded::ArtPoll(poll)));
    }

    #[test]
    fn artpollreply_roundtrip(
        ip in any::<[u8; 4]>(),
        vers in any::<u16>(),
        net in any::<u8>(), sub in any::<u8>(),
        oem in any::<u16>(), esta in any::<u16>(), status1 in any::<u8>(),
        short in arb_name(), long in arb_name(),
        num_ports in any::<u16>(),
        port_types in any::<[u8; 4]>(), sw_in in any::<[u8; 4]>(), sw_out in any::<[u8; 4]>(),
        good_out_a in any::<[u8; 4]>(), good_out_b in any::<[u8; 4]>(),
        mac in any::<[u8; 6]>(), bind_index in any::<u8>(), status2 in any::<u8>(),
        status3 in any::<u8>(), refresh in any::<u16>(), user in any::<u16>(),
        uid in any::<[u8; 6]>(), bgq in any::<u8>(),
    ) {
        let mut r = artnet::ArtPollReply {
            ip, vers_info: vers, net_switch: net, sub_switch: sub, oem, esta_man: esta, status1,
            num_ports, port_types, sw_in, sw_out, good_output_a: good_out_a,
            good_output_b: good_out_b, mac, bind_index, status2, status3, refresh_rate: refresh,
            user, default_resp_uid: uid, background_queue_policy: bgq, ..Default::default()
        };
        artnet::set_name(&mut r.short_name, &short);
        artnet::set_name(&mut r.long_name, &long);
        let mut b = [0u8; 239];
        r.encode(&mut b).unwrap();
        match decode(Protocol::ArtNet, &b) {
            Ok(Decoded::ArtPollReply(v)) => {
                prop_assert_eq!(v.to_reply(), r);
                prop_assert!(short.starts_with(v.short_name().unwrap()));
                prop_assert!(long.starts_with(v.long_name().unwrap()));
            }
            other => prop_assert!(false, "unexpected {:?}", other),
        }
    }

    #[test]
    fn sacn_data_roundtrip(
        cid in any::<[u8; 16]>(),
        name in arb_name(),
        priority in 0u8..=200,
        sync in prop_oneof![Just(0u16), 1u16..=63999],
        sequence in any::<u8>(),
        options in prop::sample::select(vec![0u8, 0x80, 0x40, 0x20, 0xE0]),
        universe in 1u16..=63999,
        data in proptest::collection::vec(any::<u8>(), 1..=512),
    ) {
        let mut b = [0u8; 638];
        let h = sacn::DataHeader {
            cid, source_name: &name, priority, sync_universe: sync, sequence, options, universe,
            slot_count: 0,
        };
        let n = sacn::write_data(&mut b, &h, &data).unwrap();
        prop_assert_eq!(n, 126 + data.len());
        match decode(Protocol::Sacn, &b[..n]) {
            Ok(Decoded::SacnData {
                cid: c, source_name, universe: u, priority: p, sequence: s, sync_universe,
                terminated, preview, force_sync, data: d,
            }) => {
                prop_assert_eq!(c, cid);
                prop_assert!(name.starts_with(source_name));
                prop_assert!(source_name.len() <= 63);
                prop_assert_eq!(u, universe);
                prop_assert_eq!(p, priority);
                prop_assert_eq!(s, sequence);
                prop_assert_eq!(sync_universe, sync);
                prop_assert_eq!(terminated, options & 0x40 != 0);
                prop_assert_eq!(preview, options & 0x80 != 0);
                prop_assert_eq!(force_sync, options & 0x20 != 0);
                prop_assert_eq!(d, &data[..]);
            }
            other => prop_assert!(false, "unexpected {:?}", other),
        }
    }

    #[test]
    fn sacn_sync_roundtrip(cid in any::<[u8; 16]>(), seq in any::<u8>(), sync in 1u16..=63999) {
        let mut b = [0u8; 49];
        sacn::write_sync(&mut b, &cid, seq, sync).unwrap();
        prop_assert_eq!(
            decode(Protocol::Sacn, &b),
            Ok(Decoded::SacnSync { cid, sync_universe: sync, sequence: seq })
        );
    }

    #[test]
    fn ddp_roundtrip(
        push in any::<bool>(),
        sequence in 0u8..=15,
        data_type in any::<u8>(),
        id in any::<u8>(),
        offset in any::<u32>(),
        timecode in proptest::option::of(any::<u32>()),
        data in proptest::collection::vec(any::<u8>(), 0..=1458),
    ) {
        let mut b = [0u8; 14 + 1458];
        let h = ddp::Header {
            flags: if push { ddp::flags::PUSH } else { 0 },
            sequence, data_type, id, offset, length: 0, timecode,
        };
        let n = ddp::write_packet(&mut b, &h, &data).unwrap();
        prop_assert_eq!(decode(Protocol::Ddp, &b[..n]), Ok(Decoded::Ddp {
            offset, push, sequence, data_type, id, timecode, data: &data,
        }));
    }

    /// Decoders never panic and never read past the datagram, whatever the input.
    #[test]
    fn decode_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..700)) {
        for p in [Protocol::ArtNet, Protocol::Sacn, Protocol::Ddp] {
            let _ = decode(p, &bytes);
        }
    }

    /// Mutating or truncating valid packets never panics; truncation is always an error or a
    /// still-consistent shorter packet.
    #[test]
    fn mutated_valid_packets_never_panic(
        which in 0usize..4,
        cut in any::<prop::sample::Index>(),
        flips in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..4),
    ) {
        let mut b = vec![0u8; 700];
        let n = match which {
            0 => artnet::write_dmx(&mut b, 1, 0, artnet::PortAddress::default(), &[5; 100]).unwrap(),
            1 => sacn::write_data(&mut b, &sacn::DataHeader {
                cid: [1; 16], source_name: "s", priority: 100, sync_universe: 0, sequence: 0,
                options: 0, universe: 9, slot_count: 0,
            }, &[5; 100]).unwrap(),
            2 => sacn::write_sync(&mut b, &[1; 16], 0, 9).unwrap(),
            _ => ddp::write_packet(&mut b, &ddp::Header {
                flags: 1, sequence: 1, data_type: 0x0B, id: 1, offset: 0, length: 0,
                timecode: None,
            }, &[5; 100]).unwrap(),
        };
        let proto = match which {
            0 => Protocol::ArtNet,
            1 | 2 => Protocol::Sacn,
            _ => Protocol::Ddp,
        };
        b.truncate(n);
        for (i, v) in &flips {
            let i = i.index(n);
            b[i] ^= v;
        }
        let _ = decode(proto, &b);
        let c = cut.index(n);
        let _ = decode(proto, &b[..c]);
    }
}

#[test]
fn truncated_packets_error() {
    let mut b = [0u8; 638];
    let n = sacn::write_data(
        &mut b,
        &sacn::DataHeader {
            cid: [0; 16],
            source_name: "s",
            priority: 100,
            sync_universe: 0,
            sequence: 0,
            options: 0,
            universe: 1,
            slot_count: 0,
        },
        &[1; 512],
    )
    .unwrap();
    for cut in 0..n {
        assert!(decode(Protocol::Sacn, &b[..cut]).is_err(), "cut {cut}");
    }
    let n = artnet::write_dmx(&mut b, 1, 0, artnet::PortAddress::default(), &[1; 512]).unwrap();
    for cut in 0..n {
        assert!(decode(Protocol::ArtNet, &b[..cut]).is_err(), "cut {cut}");
    }
    assert_eq!(decode(Protocol::Ddp, &[]), Err(DecodeError::TooShort));
}

proptest! {
    /// 04 §17.3 (5): with any send/drop pattern (gaps shorter than 128 packets), the E1.31
    /// receiver rule accepts every packet our encoder produces, in order.
    #[test]
    fn sacn_sequence_accepted_by_receiver_rule(
        start in any::<u8>(),
        gaps in proptest::collection::vec(0usize..128, 1..300),
    ) {
        use lux_core::time::{FrameIndex, MonoNs};
        use lux_output::encode::{EncoderKind, SacnEncoder, SendCtx, SeqState};
        use lux_output::plan::PacketPlan;

        let enc = EncoderKind::Sacn(SacnEncoder {
            cid: uuid::Uuid::nil(),
            source_name: "s".into(),
            priority: 100,
            sync_universe: 0,
            preview: false,
        });
        let pkt = PacketPlan { hdr: 0..0, payload: 0..1, seq_slot: 0, universe: 1, flags: 0 };
        let mut hdr = [0u8; 127];
        enc.write_header_template(&pkt, 1, &mut hdr).unwrap();
        let mut seq = SeqState::new(1);
        seq.per_slot[0] = start;
        let cx = SendCtx { frame: FrameIndex(0), now: MonoNs(0), terminating: false };
        let mut last: Option<u8> = None;
        for gap in gaps {
            for _ in 0..gap {
                enc.patch(&mut hdr, &pkt, &mut seq, &cx); // dropped on the wire
            }
            enc.patch(&mut hdr, &pkt, &mut seq, &cx);
            let Ok(Decoded::SacnData { sequence, .. }) = decode(Protocol::Sacn, &hdr) else {
                return Err(TestCaseError::fail("decode"));
            };
            if let Some(l) = last {
                prop_assert!(sacn::sequence_is_newer(l, sequence));
            }
            last = Some(sequence);
        }
    }
}
