//! Checked-in generated artefacts (01 §10.2, 07 R7, 07 §27.2):
//!
//! * `apps/studio/src/gen/proto.ts`, `compat.ts`, `curves.ts` (TypeScript for the Studio);
//! * `fixtures/lxb1/*` (LXB1 golden frames decoded by the Studio's TS decoder).
//!
//! Each test regenerates the artefact in memory and fails if the committed copy differs.
//! `LUX_UPDATE_GEN=1 cargo test -p lux-api --test generated` rewrites them.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lux_api::stream::frame::{Reassembler, split_messages};
use lux_api::stream::pixels::{
    PixelDecoder, PixelEncoder, PixelEncoderConfig, PixelEncoding, PixelFormat, PixelTap, convert,
};
use lux_api::stream::values::{ValueEntry, ValuesEncoder, decode as decode_values};
use lux_api::stream::{Lxb1Header, StreamKind};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn updating() -> bool {
    std::env::var_os("LUX_UPDATE_GEN").is_some_and(|v| v != "0")
}

/// Compare (or, when updating, write) one generated file.
fn check(path: &Path, content: &[u8], stale: &mut Vec<String>) {
    let current = std::fs::read(path).ok();
    if current.as_deref() == Some(content) {
        return;
    }
    if updating() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    } else {
        stale.push(path.display().to_string());
    }
}

fn finish(stale: &[String]) {
    assert!(
        stale.is_empty(),
        "generated files are stale (run `LUX_UPDATE_GEN=1 cargo test -p lux-api --test generated`):\n{}",
        stale.join("\n")
    );
}

// ---------------------------------------------------------------------------------------------
// TypeScript

fn compat_ts() -> String {
    use lux_graph::types::{Conversion, Elem, PortType, conversion, rate_of};
    let elems = [Elem::Scalar, Elem::Vec2, Elem::Vec3, Elem::Color];
    let mut types = vec![PortType::Frame, PortType::Texture];
    types.extend(elems.iter().map(|e| PortType::Field(*e)));
    types.extend(elems.iter().map(|e| PortType::PixelSignal(*e)));
    types.extend([
        PortType::Scalar,
        PortType::Int,
        PortType::Bool,
        PortType::Vec2,
        PortType::Vec3,
        PortType::Vec4,
        PortType::Color,
        PortType::Trigger,
        PortType::AudioFeatures,
        PortType::Selection,
        PortType::Geometry,
    ]);
    let conv = |c: Conversion| match c {
        Conversion::Same => Some("same"),
        Conversion::Promote => Some("promote"),
        Conversion::Rasterize => Some("rasterize"),
        Conversion::Incompatible => None,
    };
    let mut s = String::new();
    s.push_str(lux_api::schema::TS_HEADER);
    s.push_str(
        "// Port compatibility matrix (02 §3.5, M0 rule set): `COMPAT[from][to]` is how an output\n\
         // of type `from` feeds an input of type `to`; a missing entry means incompatible.\n\n",
    );
    let names: Vec<String> = types.iter().map(ToString::to_string).collect();
    let _ = writeln!(
        s,
        "export type PortTypeName =\n{};\n",
        names
            .iter()
            .map(|n| format!("  | '{n}'"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    s.push_str("export type Conversion = 'same' | 'promote' | 'rasterize';\n\n");
    s.push_str("export type Rate = 'Compile' | 'Control' | 'Render';\n\n");
    s.push_str("/** Evaluation rate of each port type (02 §3.2). */\n");
    s.push_str("export const RATE: Readonly<Record<PortTypeName, Rate>> = {\n");
    for t in &types {
        let _ = writeln!(s, "  '{t}': '{:?}',", rate_of(*t));
    }
    s.push_str("};\n\n");
    s.push_str(
        "export const COMPAT: Readonly<Record<PortTypeName, Readonly<Partial<Record<PortTypeName, Conversion>>>>> = {\n",
    );
    for from in &types {
        let entries: Vec<String> = types
            .iter()
            .filter_map(|to| conv(conversion(*from, *to)).map(|c| format!("'{to}': '{c}'")))
            .collect();
        let _ = writeln!(s, "  '{from}': {{ {} }},", entries.join(", "));
    }
    s.push_str("};\n");
    s
}

#[test]
fn typescript_is_up_to_date() {
    let dir = repo_root().join("apps/studio/src/gen");
    let mut stale = Vec::new();
    check(
        &dir.join("proto.ts"),
        lux_api::schema::typescript().unwrap().as_bytes(),
        &mut stale,
    );
    check(
        &dir.join("curves.ts"),
        lux_api::curve::typescript().unwrap().as_bytes(),
        &mut stale,
    );
    check(&dir.join("compat.ts"), compat_ts().as_bytes(), &mut stale);
    finish(&stale);
}

// ---------------------------------------------------------------------------------------------
// LXB1 fixtures

/// Deterministic animated linear RGBW frame.
fn frame_pixels(n: usize, t: usize) -> Vec<[f32; 4]> {
    #[allow(clippy::cast_precision_loss)]
    (0..n)
        .map(|i| {
            let x = ((i * 7 + t * 13) % 101) as f32 / 100.0;
            // Only a part of the strip changes per frame, so deltas compress.
            let moving = if (i + t * 3) % 10 < 3 { x } else { 0.25 };
            [
                moving,
                (i % 17) as f32 / 16.0,
                1.0 - moving,
                (i % 5) as f32 / 8.0,
            ]
        })
        .collect()
}

struct PixelCase {
    name: &'static str,
    format: PixelFormat,
    encoding: PixelEncoding,
    pixels: usize,
    max_chunk: usize,
    description: &'static str,
}

const FRAMES: usize = 12;
/// 400 ms per frame: a timed keyframe every 5 frames (2 s, 01 §10.8).
const FRAME_NS: u64 = 400_000_000;

fn pixel_fixture(c: &PixelCase) -> (Vec<u8>, Vec<u8>, String) {
    let mut cfg = PixelEncoderConfig::new(3, c.encoding);
    cfg.max_chunk = c.max_chunk;
    let mut enc = PixelEncoder::new(cfg);
    let mut msgs: Vec<Arc<[u8]>> = Vec::new();
    let mut expected = Vec::new();
    let mut conv = Vec::new();
    for t in 0..FRAMES {
        let rgbw = frame_pixels(c.pixels, t);
        #[allow(clippy::cast_possible_truncation)]
        let sub = convert(
            &rgbw,
            0,
            c.pixels as u32,
            1,
            c.format,
            PixelTap::Master,
            &mut conv,
        );
        expected.extend_from_slice(&conv);
        enc.encode(&sub, &conv, 7, t as u64 * FRAME_NS, false, &mut msgs)
            .unwrap();
    }
    let bin: Vec<u8> = msgs.iter().flat_map(|m| m.iter().copied()).collect();
    // The Rust decoder must reproduce the expected bytes from the file alone.
    let mut re = Reassembler::new();
    let mut dec = PixelDecoder::new();
    let mut decoded = Vec::new();
    let mut frames = 0;
    for m in split_messages(&bin).unwrap() {
        if let Some(a) = re.push(m).unwrap() {
            let header: Lxb1Header = a.header;
            assert_eq!(header.kind, StreamKind::Pixels);
            let payload = a.payload.to_vec();
            let d = dec.decode(&header, &payload).unwrap();
            decoded.extend_from_slice(d.data);
            frames += 1;
        }
    }
    assert_eq!(frames, FRAMES, "{}", c.name);
    assert_eq!(decoded, expected, "{}", c.name);
    let meta = format!(
        "{{\n  \"frames\": {FRAMES},\n  \"description\": \"{}\"\n}}\n",
        c.description
    );
    (bin, expected, meta)
}

fn values_fixture() -> (Vec<u8>, Vec<u8>, String) {
    let mut enc = ValuesEncoder::new(9);
    // slot 0 scalar, 1 vec4 (colour), 2 scalar, 3 not streamed, 4 vec2.
    let widths = [1u8, 4, 1, 0, 2];
    let mut msgs = Vec::new();
    let mut frames = 0;
    for t in 0..FRAMES {
        #[allow(clippy::cast_precision_loss)]
        let tf = t as f32;
        let resolved = [
            [tf * 0.1, 0.0, 0.0, 0.0],
            [0.5, 0.25, if t % 3 == 0 { 1.0 } else { 0.5 }, 1.0],
            [if t < 6 { 0.0 } else { 1.0 }, 0.0, 0.0, 0.0],
            [tf, 0.0, 0.0, 0.0],
            [0.125, -tf, 0.0, 0.0],
        ];
        if enc
            .encode(&resolved, &widths, 3, t as u64 * FRAME_NS, &mut msgs)
            .unwrap()
        {
            frames += 1;
        }
    }
    let bin: Vec<u8> = msgs.iter().flat_map(|m| m.iter().copied()).collect();
    let mut expected = Vec::new();
    let mut re = Reassembler::new();
    for m in split_messages(&bin).unwrap() {
        if let Some(a) = re.push(m).unwrap() {
            for e in decode_values(a.payload).unwrap() {
                match e {
                    ValueEntry::Scalar { slot, value } => {
                        expected.extend_from_slice(&slot.to_le_bytes());
                        expected.extend_from_slice(&value.to_le_bytes());
                    }
                    ValueEntry::Vector { slot, value } => {
                        expected.extend_from_slice(&(slot | 0x8000_0000).to_le_bytes());
                        for v in value {
                            expected.extend_from_slice(&v.to_le_bytes());
                        }
                    }
                }
            }
        }
    }
    let meta = format!(
        "{{\n  \"frames\": {frames},\n  \"description\": \"values: scalar slots 0 and 2, vec4 slot 1, vec2 slot 4 (sent as 4 floats), slot 3 not streamed; changed slots only, keyframes every 2 s\"\n}}\n"
    );
    (bin, expected, meta)
}

#[test]
fn lxb1_fixtures_are_up_to_date() {
    let dir = repo_root().join("fixtures/lxb1");
    let cases = [
        PixelCase {
            name: "pixels_raw_rgb8",
            format: PixelFormat::Rgb8,
            encoding: PixelEncoding::Raw,
            pixels: 300,
            max_chunk: 1 << 20,
            description: "pixels rgb8, raw (every frame a keyframe), 300 px",
        },
        PixelCase {
            name: "pixels_lz4_rgbw8",
            format: PixelFormat::Rgbw8,
            encoding: PixelEncoding::Lz4,
            pixels: 300,
            max_chunk: 1 << 20,
            description: "pixels rgbw8, lz4 (every frame a keyframe), 300 px",
        },
        PixelCase {
            name: "pixels_delta_lz4_rgb8",
            format: PixelFormat::Rgb8,
            encoding: PixelEncoding::DeltaLz4,
            pixels: 300,
            max_chunk: 1 << 20,
            description: "pixels rgb8, delta+lz4 against the last keyframe (keyframe every 5 frames), 300 px",
        },
        PixelCase {
            name: "pixels_delta_lz4_chunked",
            format: PixelFormat::Rgb8,
            encoding: PixelEncoding::DeltaLz4,
            pixels: 5000,
            max_chunk: 4096,
            description: "pixels rgb8, delta+lz4, 5000 px, frames split into 4096-byte chunks",
        },
        PixelCase {
            name: "pixels_raw_rgb565",
            format: PixelFormat::Rgb565,
            encoding: PixelEncoding::Raw,
            pixels: 64,
            max_chunk: 1 << 20,
            description: "pixels rgb565 (little-endian u16, 5-6-5), raw, 64 px",
        },
        PixelCase {
            name: "pixels_lz4_rgb16f",
            format: PixelFormat::Rgb16f,
            encoding: PixelEncoding::Lz4,
            pixels: 64,
            max_chunk: 1 << 20,
            description: "pixels rgb16f (3 x IEEE binary16, linear), lz4, 64 px",
        },
    ];
    let mut stale = Vec::new();
    for c in &cases {
        let (bin, expected, meta) = pixel_fixture(c);
        check(&dir.join(format!("{}.bin", c.name)), &bin, &mut stale);
        check(
            &dir.join(format!("{}.expected.bin", c.name)),
            &expected,
            &mut stale,
        );
        check(
            &dir.join(format!("{}.json", c.name)),
            meta.as_bytes(),
            &mut stale,
        );
    }
    let (bin, expected, meta) = values_fixture();
    check(&dir.join("values_mixed.bin"), &bin, &mut stale);
    check(
        &dir.join("values_mixed.expected.bin"),
        &expected,
        &mut stale,
    );
    check(&dir.join("values_mixed.json"), meta.as_bytes(), &mut stale);
    finish(&stale);
}
