//! `StageGpu` on a real device (M1e StageGpu ↔ M1d GpuContext, 03 §9.5, row 03-10):
//!
//! - a full upload leaves exactly the bytes of the CPU reference sink (`CpuStageMirror`) in
//!   all eight bind-group-1 buffers;
//! - a geometry-only edit writes three buffers **in place** (same set, same generation), and
//!   the device bytes again equal the mirror's;
//! - a topology edit uploads a new set; contract violations (`NoBase`, `SizeChanged`) leave the
//!   residency untouched;
//! - the WGSL struct declarations, reflected with naga, have exactly the member offsets and
//!   strides the packers write (so a kernel reads what `lux-stage` packed);
//! - the layout version agrees between `lux-stage`, the codegen ABI and the emitted WGSL.
//!
//! Device tests start with `gpu_or_skip` (a loud skip, or a failure under `LUX_REQUIRE_GPU=1`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use lux_core::id::Id;
use lux_model::doc::stage::{
    Corner, EmitterId, LineParams, MatrixParams, NodeRangeSet, Orientation, Prop, PropModel,
    Spacing, Stage, StringLayout, Transform3,
};
use lux_render::gpu::testenv::gpu_or_skip;
use lux_render::gpu::{GpuContext, StageGpu};
use lux_stage::gpu::{
    CpuStageMirror, EMITTER_STRIDE, HEADER_SIZE, STAGE_GPU_LAYOUT_VERSION, STRAND_STRIDE,
    StageBufferKind, StageGpuError, StageGpuSink, StageUploadPlan, WGSL_EMITTER_RANGE,
    WGSL_STAGE_HEADER, WGSL_STRAND_RANGE, pack_upload,
};
use lux_stage::{CompiledStage, StageCompiler};
use wgpu::naga;

// ---------------------------------------------------------------------------------------------
// Fixtures

fn line(n: u128, nodes: u32, x: f32) -> Prop {
    Prop {
        id: Id::from_u128(n),
        name: format!("L{n}"),
        model: PropModel::Line(LineParams {
            nodes,
            strings: 1,
            length_m: 1.5,
            spacing: Spacing::Centers,
        }),
        transform: Transform3 {
            translation: [x, n as f32, 0.25],
            ..Transform3::default()
        },
        parent: None,
        color_model: Default::default(),
        lights_per_node: 1,
        reverse: false,
        hidden_nodes: NodeRangeSet::default(),
        tags: Default::default(),
        enabled: true,
        notes: String::new(),
        locked: false,
        buffer_style: None,
    }
}

fn matrix(n: u128) -> Prop {
    let mut p = line(n, 1, -2.0);
    p.model = PropModel::Matrix(MatrixParams {
        layout: StringLayout {
            strings: 3,
            nodes_per_string: 5,
            strands_per_string: 2,
        },
        orientation: Orientation::Horizontal,
        start: Corner::BottomLeft,
        zigzag: true,
        size_m: None,
        pitch_m: None,
        panels: None,
    });
    p
}

fn stage(props: Vec<Prop>) -> Stage {
    let mut s = Stage::default();
    for p in props {
        s.emitter_order.push_back(EmitterId::Prop(p.id));
        s.props.insert(p.id, p);
    }
    s
}

/// Three stages from one compiler: base, the base with one prop moved (geometry only), and
/// the base with a prop added (topology).
fn stages() -> [Arc<CompiledStage>; 3] {
    let base = vec![line(1, 30, 0.0), matrix(2), line(3, 70, 1.0)];
    let mut moved = base.clone();
    moved[0].transform.translation[0] += 0.75;
    moved[2].transform.translation[2] -= 2.0;
    let mut grown = moved.clone();
    grown.push(line(4, 9, 3.0));
    let mut comp = StageCompiler::default();
    let a = comp.compile(&stage(base));
    let b = comp.compile(&stage(moved));
    let c = comp.compile(&stage(grown));
    assert_eq!(a.table().topo_version, b.table().topo_version);
    assert_ne!(a.table().geom_version, b.table().geom_version);
    assert_ne!(b.table().topo_version, c.table().topo_version);
    [a, b, c]
}

/// Blocking readback of a whole buffer (tests only).
fn read(gpu: &GpuContext, src: &wgpu::Buffer) -> Vec<u8> {
    let size = src.size();
    let dst = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test.readback"),
        size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    enc.copy_buffer_to_buffer(src, 0, &dst, 0, size);
    gpu.queue.submit(Some(enc.finish()));
    let slice = dst.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    gpu.device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(10)),
        })
        .expect("poll");
    rx.recv().expect("map callback").expect("map");
    let out = slice.get_mapped_range().expect("mapped range").to_vec();
    dst.unmap();
    out
}

/// Asserts that every buffer resident in `dev` holds the mirror's bytes (device buffers are
/// at least 4 bytes and 4-aligned; the mirror's images are both already).
fn assert_matches_mirror(gpu: &GpuContext, dev: &StageGpu, mirror: &CpuStageMirror) {
    let set = dev.buffers().expect("resident set");
    for kind in StageBufferKind::ALL {
        let want = &mirror.buffers[&kind];
        let got = read(gpu, set.get(kind).expect("buffer of kind"));
        assert_eq!(got.len(), want.len(), "{kind:?}: size");
        assert!(
            got == *want,
            "{kind:?}: device bytes differ from the CPU mirror"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Device tests

#[test]
fn full_then_geometry_then_topology_matches_cpu_mirror() {
    let Some(gpu) = gpu_or_skip("full_then_geometry_then_topology_matches_cpu_mirror") else {
        return;
    };
    let [a, b, c] = stages();
    let mut dev = StageGpu::new(Arc::clone(&gpu));
    let mut mirror = CpuStageMirror::default();

    // First upload: full, eight buffers.
    assert_eq!(dev.sync(a.table()).unwrap(), StageUploadPlan::Full);
    mirror
        .apply(&pack_upload(a.table(), mirror.resident()))
        .unwrap();
    assert_eq!(dev.resident(), mirror.resident());
    assert_matches_mirror(&gpu, &dev, &mirror);
    let stats = dev.stats();
    assert_eq!((stats.full, stats.geometry, stats.writes), (1, 0, 8));
    let first = dev.buffers().unwrap().clone();
    assert!(dev.columns_for(a.table()).is_some());
    assert!(
        dev.columns_for(b.table()).is_none(),
        "stale table must not bind"
    );

    // Geometry-only edit: header, positions, emitter ranges, in place.
    assert_eq!(dev.sync(b.table()).unwrap(), StageUploadPlan::GeometryOnly);
    mirror
        .apply(&pack_upload(b.table(), mirror.resident()))
        .unwrap();
    assert_matches_mirror(&gpu, &dev, &mirror);
    let stats = dev.stats();
    assert_eq!((stats.full, stats.geometry, stats.writes), (1, 1, 11));
    assert_eq!(stats.belt_fallbacks, 0, "uploads go through the belt");
    let same = dev.buffers().unwrap();
    assert_eq!(same.generation(), first.generation(), "no new set");
    for kind in StageBufferKind::ALL {
        assert!(
            same.get(kind) == first.get(kind),
            "{kind:?}: a geometry edit must keep the buffer (bind groups stay valid)"
        );
    }
    // The old handles (what a running epoch's bind groups hold) see the new positions.
    let pos = read(&gpu, first.get(StageBufferKind::Pos).unwrap());
    assert!(pos == mirror.buffers[&StageBufferKind::Pos]);

    // Unchanged: nothing written.
    assert_eq!(dev.sync(b.table()).unwrap(), StageUploadPlan::Unchanged);
    assert_eq!(dev.stats().writes, 11);

    // Topology edit: a new set; the old handles keep the old (valid) contents.
    assert_eq!(dev.sync(c.table()).unwrap(), StageUploadPlan::Full);
    mirror
        .apply(&pack_upload(c.table(), mirror.resident()))
        .unwrap();
    assert_matches_mirror(&gpu, &dev, &mirror);
    let grown = dev.buffers().unwrap();
    assert_eq!(grown.generation(), first.generation() + 1);
    assert!(grown.get(StageBufferKind::Pos) != first.get(StageBufferKind::Pos));
    let old_header = read(&gpu, first.get(StageBufferKind::Header).unwrap());
    assert_eq!(
        u32::from_le_bytes(old_header[4..8].try_into().unwrap()),
        b.table().len,
        "the previous set is left as the running epoch last saw it"
    );
    assert_eq!(dev.stats().full, 2);
}

#[test]
fn contract_violations_leave_the_residency_untouched() {
    let Some(gpu) = gpu_or_skip("contract_violations_leave_the_residency_untouched") else {
        return;
    };
    let [a, b, _] = stages();

    // Geometry-only with nothing resident.
    let mut fresh = StageGpu::new(Arc::clone(&gpu));
    let geometry = pack_upload(
        b.table(),
        Some((a.table().topo_version, a.table().geom_version)),
    );
    assert_eq!(geometry.plan, StageUploadPlan::GeometryOnly);
    assert!(matches!(fresh.apply(&geometry), Err(StageGpuError::NoBase)));
    assert_eq!(fresh.resident(), None);
    assert!(fresh.buffers().is_none());

    // Geometry-only whose position image does not fit the resident buffer.
    let mut dev = StageGpu::new(Arc::clone(&gpu));
    dev.sync(a.table()).unwrap();
    let before = dev.resident();
    let mut bad = geometry.clone();
    let pos = bad
        .buffers
        .iter_mut()
        .find(|p| p.kind == StageBufferKind::Pos)
        .unwrap();
    pos.bytes.truncate(pos.bytes.len() - 16);
    assert!(matches!(
        dev.apply(&bad),
        Err(StageGpuError::SizeChanged(StageBufferKind::Pos))
    ));
    assert_eq!(dev.resident(), before);
    assert_eq!(dev.stats().geometry, 0);

    // The valid upload still applies afterwards.
    dev.apply(&geometry).unwrap();
    assert_eq!(
        dev.resident(),
        Some((b.table().topo_version, b.table().geom_version))
    );
}

// ---------------------------------------------------------------------------------------------
// Layout (no device)

/// `(member name → offset, struct span)` of struct `name` in `src`, as naga lays it out.
fn naga_layout(src: &str, name: &str) -> (Vec<(String, u32)>, u32) {
    let module = naga::front::wgsl::parse_str(src).expect("WGSL parses");
    for (_, ty) in module.types.iter() {
        if ty.name.as_deref() != Some(name) {
            continue;
        }
        if let naga::TypeInner::Struct { members, span } = &ty.inner {
            let m = members
                .iter()
                .map(|m| (m.name.clone().unwrap_or_default(), m.offset))
                .collect();
            return (m, *span);
        }
    }
    panic!("struct {name} not found");
}

fn offset(layout: &[(String, u32)], member: &str) -> usize {
    layout
        .iter()
        .find(|(n, _)| n == member)
        .map(|(_, o)| *o as usize)
        .unwrap_or_else(|| panic!("member {member}"))
}

fn u32_at(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

fn f32_at(b: &[u8], off: usize) -> f32 {
    f32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

#[test]
fn wgsl_struct_layouts_match_the_packers() {
    // Declared the way codegen declares them: header as a uniform, ranges as storage arrays.
    let src = format!(
        "{WGSL_STAGE_HEADER}{WGSL_EMITTER_RANGE}{WGSL_STRAND_RANGE}\
         @group(1) @binding(0) var<uniform> stage: StageHeader;\n\
         @group(1) @binding(3) var<storage, read> stage_emitters: array<EmitterRange>;\n\
         @group(1) @binding(4) var<storage, read> stage_strands: array<StrandRange>;\n"
    );
    let (h, h_span) = naga_layout(&src, "StageHeader");
    let (e, e_span) = naga_layout(&src, "EmitterRange");
    let (s, s_span) = naga_layout(&src, "StrandRange");
    assert_eq!(h_span as usize, HEADER_SIZE);
    assert_eq!(e_span as usize, EMITTER_STRIDE);
    assert_eq!(s_span as usize, STRAND_STRIDE);

    let [_, _, c] = stages();
    let t = c.table();
    let up = pack_upload(t, None);
    let get = |k| &up.buffers.iter().find(|b| b.kind == k).unwrap().bytes;

    // Header: every member the kernels read, at naga's offsets.
    let hb = get(StageBufferKind::Header);
    assert_eq!(
        u32_at(hb, offset(&h, "layout_version")),
        STAGE_GPU_LAYOUT_VERSION
    );
    assert_eq!(u32_at(hb, offset(&h, "len")), t.len);
    assert_eq!(u32_at(hb, offset(&h, "padded_len")), t.padded_len);
    assert_eq!(
        u32_at(hb, offset(&h, "emitter_count")) as usize,
        t.emitters.len()
    );
    assert_eq!(
        u32_at(hb, offset(&h, "strand_count")) as usize,
        t.strands.len()
    );
    for k in 0..3 {
        let (mn, inv) = t.norm_span(k);
        assert_eq!(
            f32_at(hb, offset(&h, "bounds_min") + 4 * k).to_bits(),
            mn.to_bits()
        );
        assert_eq!(
            f32_at(hb, offset(&h, "inv_extent") + 4 * k).to_bits(),
            inv.to_bits()
        );
    }

    // Emitter ranges at stride `e_span`.
    let eb = get(StageBufferKind::Emitters);
    for (i, r) in t.emitters.iter().enumerate() {
        let base = i * e_span as usize;
        assert_eq!(u32_at(eb, base + offset(&e, "first")), r.first);
        assert_eq!(u32_at(eb, base + offset(&e, "len")), r.len);
        assert_eq!(
            u32_at(eb, base + offset(&e, "strand_first")),
            r.strand_first
        );
        assert_eq!(
            u32_at(eb, base + offset(&e, "strand_count")),
            r.strand_count
        );
        for k in 0..3 {
            assert_eq!(
                f32_at(eb, base + offset(&e, "bounds_min") + 4 * k).to_bits(),
                r.bounds_min[k].to_bits()
            );
            assert_eq!(
                f32_at(eb, base + offset(&e, "centroid") + 4 * k).to_bits(),
                r.centroid[k].to_bits()
            );
        }
    }

    // Strand ranges at stride `s_span`.
    let sb = get(StageBufferKind::Strands);
    assert!(!t.strands.is_empty());
    for (i, r) in t.strands.iter().enumerate() {
        let base = i * s_span as usize;
        assert_eq!(u32_at(sb, base + offset(&s, "emitter")), r.emitter);
        assert_eq!(u32_at(sb, base + offset(&s, "first")), r.first);
        assert_eq!(u32_at(sb, base + offset(&s, "len")), r.len);
    }
}

#[test]
fn layout_version_agrees_across_stage_abi_and_codegen() {
    assert_eq!(
        lux_graph::wgsl::abi::STAGE_LAYOUT_VERSION,
        STAGE_GPU_LAYOUT_VERSION
    );
    for kind in StageBufferKind::ALL {
        assert_eq!(StageBufferKind::from_binding(kind.binding()), Some(kind));
    }
    assert_eq!(StageBufferKind::from_binding(8), None);
    assert!(StageBufferKind::Header.is_uniform());
}
