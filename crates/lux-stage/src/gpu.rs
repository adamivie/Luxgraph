//! StageGpu upload contract (03 §9.5, M1e ↔ M1d seam).
//!
//! `lux-stage` never touches a GPU device. It produces a [`StageUpload`]: little-endian,
//! std430/std140-compatible byte images of the stage buffers plus a [`StageUploadPlan`] that
//! says which of them changed. M1d's `lux_render::gpu::stage::StageGpu` implements
//! [`StageGpuSink`] on its `GpuContext` and copies the bytes through its upload belt into bind
//! group 1, the group every generated kernel reads its per-pixel attributes from (02 §7.4).
//! The CPU path ([`CpuStageMirror`]) implements the same trait and is what the tests here
//! verify, so the byte layout is pinned independently of any device.
//!
//! ## Bind group 1 (WGSL, layout version 2)
//!
//! | binding | buffer | WGSL | stride | content |
//! |---|---|---|---|---|
//! | 0 | [`StageBufferKind::Header`] | `var<uniform> stage: StageHeader` | 96 B | counts, versions, bounds, `inv_extent` |
//! | 1 | [`StageBufferKind::Pos`] | `px_pos: array<vec4<f32>>` | 16 B | xyz (metres), w = per-pixel random in `[0, 1)` |
//! | 2 | [`StageBufferKind::Topo`] | `px_topo: array<vec4<u32>>` | 16 B | emitter, prop-local wire index, global strand, index in strand |
//! | 3 | [`StageBufferKind::Emitters`] | `stage_emitters: array<EmitterRange>` | 96 B | [`EmitterRange`] |
//! | 4 | [`StageBufferKind::Strands`] | `stage_strands: array<StrandRange>` | 32 B | [`StrandRange`] |
//! | 5 | [`StageBufferKind::StrandList`] | `stage_strand_list: array<u32>` | 4 B | non-contiguous strand pixels |
//! | 6 | [`StageBufferKind::Lens`] | `px_lens: array<vec4<f32>>` | 16 B | prop len, prop u, strand len, strand u |
//! | 7 | [`StageBufferKind::PixelU`] | `px_u: array<f32>` | 4 B | pixel u = `i / max(N − 1, 1)` |
//!
//! The WGSL struct declarations are [`WGSL_STAGE_HEADER`], [`WGSL_EMITTER_RANGE`] and
//! [`WGSL_STRAND_RANGE`]; M1d's tests reflect them with naga and assert every member offset
//! against the packers here.
//!
//! Bindings 6 and 7 are **derived topology columns**: quotients ([`unit_coord`]) computed once
//! on the CPU with the same function the CPU VM uses, so the GPU never evaluates a quotient
//! for a pixel attribute (M1d precision contract: no quotient feeds a discontinuity). The
//! normalised position (`PosNorm*`) is *not* a column: it is `(p − min) · inv_extent`, a
//! subtraction and a multiplication (correctly rounded on every backend), evaluated in the
//! kernel from `px_pos` and the header, whose `inv_extent` comes from
//! [`PixelTable::norm_span`], the same constants the VM uses. That keeps geometry edits to the
//! three buffers below.
//!
//! Per-pixel arrays are `padded_len` rows (multiple of 64) so a workgroup of 64 never reads
//! out of bounds; padding rows are zero. Empty arrays are uploaded as one zeroed element (wgpu
//! rejects zero-sized bindings).
//!
//! ## What is uploaded when
//!
//! * **Topology change** (`topo_version` differs, or first upload): [`StageUploadPlan::Full`],
//!   every buffer; buffers may be reallocated (size changed), so the bind groups that use them
//!   are rebuilt with the new epoch's GPU half.
//! * **Geometry-only change** (`topo_version` equal, `geom_version` differs):
//!   [`StageUploadPlan::GeometryOnly`]: `Header`, `Pos` and `Emitters` (bounds and centroids
//!   live in [`EmitterRange`]), written in place. Sizes are unchanged by construction, so every
//!   bind group stays valid; the derived columns depend on topology only.
//! * **Neither**: [`StageUploadPlan::Unchanged`], nothing.
//!
//! [`STAGE_GPU_LAYOUT_VERSION`] is bumped whenever this table changes; codegen emits it as the
//! WGSL constant `STAGE_LAYOUT_VERSION` and M1d's tests assert the two agree.

use std::collections::BTreeMap;

use thiserror::Error;

use crate::pixel_table::{
    EmitterRange, GeometryVersion, PixelTable, StrandRange, TopologyVersion, unit_coord,
};

/// Version of the byte layout described in the module docs (2: `inv_extent` in the header,
/// derived `Lens` / `PixelU` columns, kernels read their pixel attributes from this group).
pub const STAGE_GPU_LAYOUT_VERSION: u32 = 2;
/// Size of [`StageGpuHeader`] in bytes.
pub const HEADER_SIZE: usize = 96;
/// Size of one packed [`EmitterRange`].
pub const EMITTER_STRIDE: usize = 96;
/// Size of one packed [`StrandRange`].
pub const STRAND_STRIDE: usize = 32;

/// WGSL declaration of the header (binding 0), matching [`StageGpuHeader::pack`].
pub const WGSL_STAGE_HEADER: &str = "struct StageHeader {\n  layout_version: u32,\n  len: u32,\n  padded_len: u32,\n  emitter_count: u32,\n  strand_count: u32,\n  strand_list_len: u32,\n  _pad0: u32,\n  _pad1: u32,\n  topo_version: vec2<u32>,\n  geom_version: vec2<u32>,\n  bounds_min: vec4<f32>,\n  bounds_max: vec4<f32>,\n  inv_extent: vec4<f32>,\n}\n";

/// WGSL declaration of one emitter range (binding 3), matching the packer.
pub const WGSL_EMITTER_RANGE: &str = "struct EmitterRange {\n  first: u32,\n  len: u32,\n  node_count: u32,\n  strand_first: u32,\n  strand_count: u32,\n  native_w: u32,\n  native_h: u32,\n  kind: u32,\n  bounds_min: vec4<f32>,\n  bounds_max: vec4<f32>,\n  centroid: vec4<f32>,\n  id_lo: u32,\n  id_hi: u32,\n  _pad0: u32,\n  _pad1: u32,\n}\n";

/// WGSL declaration of one strand range (binding 4), matching the packer.
pub const WGSL_STRAND_RANGE: &str = "struct StrandRange {\n  emitter: u32,\n  first: u32,\n  len: u32,\n  stride: i32,\n  list_offset: u32,\n  closed: u32,\n  _pad0: u32,\n  _pad1: u32,\n}\n";

/// Buffers of bind group 1, in binding order.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StageBufferKind {
    /// Binding 0: uniform header.
    Header,
    /// Binding 1: positions.
    Pos,
    /// Binding 2: topology columns.
    Topo,
    /// Binding 3: emitter ranges.
    Emitters,
    /// Binding 4: strand ranges.
    Strands,
    /// Binding 5: strand index list.
    StrandList,
    /// Binding 6: derived `[prop len, prop u, strand len, strand u]` per pixel.
    Lens,
    /// Binding 7: derived pixel u per pixel.
    PixelU,
}

impl StageBufferKind {
    /// All kinds in binding order.
    pub const ALL: [Self; 8] = [
        Self::Header,
        Self::Pos,
        Self::Topo,
        Self::Emitters,
        Self::Strands,
        Self::StrandList,
        Self::Lens,
        Self::PixelU,
    ];

    /// WGSL binding index in group 1.
    #[must_use]
    pub const fn binding(self) -> u32 {
        self as u32
    }

    /// The kind bound at `binding`, if any.
    #[must_use]
    pub fn from_binding(binding: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.binding() == binding)
    }

    /// `true` for the uniform header, `false` for the read-only storage buffers.
    #[must_use]
    pub const fn is_uniform(self) -> bool {
        matches!(self, Self::Header)
    }

    /// Stride of one element in bytes (the size of the whole header for [`Self::Header`]).
    #[must_use]
    pub const fn stride(self) -> usize {
        match self {
            Self::Header => HEADER_SIZE,
            Self::Pos | Self::Topo | Self::Lens => 16,
            Self::Emitters => EMITTER_STRIDE,
            Self::Strands => STRAND_STRIDE,
            Self::StrandList | Self::PixelU => 4,
        }
    }
}

/// Which buffers an upload carries.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum StageUploadPlan {
    /// Everything (first upload or topology change).
    Full,
    /// Header, positions and emitter ranges only.
    GeometryOnly,
    /// Nothing changed.
    Unchanged,
}

impl StageUploadPlan {
    /// Decides the plan from the versions currently on the device (`None` = nothing uploaded).
    #[must_use]
    pub fn decide(
        on_device: Option<(TopologyVersion, GeometryVersion)>,
        table: &PixelTable,
    ) -> Self {
        match on_device {
            None => Self::Full,
            Some((t, _)) if t != table.topo_version => Self::Full,
            Some((_, g)) if g != table.geom_version => Self::GeometryOnly,
            Some(_) => Self::Unchanged,
        }
    }

    /// Buffers carried by this plan.
    #[must_use]
    pub fn kinds(self) -> &'static [StageBufferKind] {
        match self {
            Self::Full => &StageBufferKind::ALL,
            Self::GeometryOnly => &[
                StageBufferKind::Header,
                StageBufferKind::Pos,
                StageBufferKind::Emitters,
            ],
            Self::Unchanged => &[],
        }
    }
}

/// Uniform header (binding 0), [`HEADER_SIZE`] bytes, declared by [`WGSL_STAGE_HEADER`]:
///
/// ```wgsl
/// struct StageHeader {
///   layout_version: u32, len: u32, padded_len: u32, emitter_count: u32,
///   strand_count: u32, strand_list_len: u32, _pad0: u32, _pad1: u32,
///   topo_version: vec2<u32>, geom_version: vec2<u32>,   // lo, hi
///   bounds_min: vec4<f32>, bounds_max: vec4<f32>,
///   inv_extent: vec4<f32>,                               // PixelTable::norm_span(k).1
/// }
/// ```
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct StageGpuHeader {
    /// [`STAGE_GPU_LAYOUT_VERSION`].
    pub layout_version: u32,
    /// Live pixels.
    pub len: u32,
    /// Rows of the per-pixel arrays.
    pub padded_len: u32,
    /// Emitters.
    pub emitter_count: u32,
    /// Strands.
    pub strand_count: u32,
    /// Strand list entries.
    pub strand_list_len: u32,
    /// Topology version.
    pub topo_version: TopologyVersion,
    /// Geometry version.
    pub geom_version: GeometryVersion,
    /// Stage bounds min (w = 0).
    pub bounds_min: [f32; 4],
    /// Stage bounds max (w = 0).
    pub bounds_max: [f32; 4],
    /// `1 / extent` per axis (0 on a degenerate axis; w = 0), from
    /// [`PixelTable::norm_span`]: kernels compute `PosNorm*` as `(p − bounds_min) ·
    /// inv_extent` with these exact constants.
    pub inv_extent: [f32; 4],
}

impl StageGpuHeader {
    /// Header of `table`.
    #[must_use]
    pub fn of(table: &PixelTable) -> Self {
        let [x0, y0, z0] = table.bounds.min;
        let [x1, y1, z1] = table.bounds.max;
        Self {
            layout_version: STAGE_GPU_LAYOUT_VERSION,
            len: table.len,
            padded_len: table.padded_len,
            emitter_count: len_u32(table.emitters.len()),
            strand_count: len_u32(table.strands.len()),
            strand_list_len: len_u32(table.strand_list.len()),
            topo_version: table.topo_version,
            geom_version: table.geom_version,
            bounds_min: [x0, y0, z0, 0.0],
            bounds_max: [x1, y1, z1, 0.0],
            inv_extent: [
                table.norm_span(0).1,
                table.norm_span(1).1,
                table.norm_span(2).1,
                0.0,
            ],
        }
    }

    /// Packs the header ([`HEADER_SIZE`] bytes, little-endian).
    #[must_use]
    pub fn pack(&self) -> Vec<u8> {
        let mut w = Writer::with_capacity(HEADER_SIZE);
        w.u32(self.layout_version);
        w.u32(self.len);
        w.u32(self.padded_len);
        w.u32(self.emitter_count);
        w.u32(self.strand_count);
        w.u32(self.strand_list_len);
        w.u32(0);
        w.u32(0);
        w.u64(self.topo_version);
        w.u64(self.geom_version);
        w.f32s(&self.bounds_min);
        w.f32s(&self.bounds_max);
        w.f32s(&self.inv_extent);
        w.0
    }
}

/// One packed buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackedBuffer {
    /// Which buffer.
    pub kind: StageBufferKind,
    /// Bytes (std430, little-endian).
    pub bytes: Vec<u8>,
}

/// An upload produced on the Compiler thread and consumed by a [`StageGpuSink`].
#[derive(Clone, Debug, PartialEq)]
pub struct StageUpload {
    /// Plan.
    pub plan: StageUploadPlan,
    /// Header of the new table.
    pub header: StageGpuHeader,
    /// Buffers in binding order (exactly `plan.kinds()`).
    pub buffers: Vec<PackedBuffer>,
}

/// Packs the buffers `table` needs given what is on the device. Compiler thread (allocates).
#[must_use]
pub fn pack_upload(
    table: &PixelTable,
    on_device: Option<(TopologyVersion, GeometryVersion)>,
) -> StageUpload {
    let plan = StageUploadPlan::decide(on_device, table);
    let header = StageGpuHeader::of(table);
    let buffers = plan
        .kinds()
        .iter()
        .map(|&kind| PackedBuffer {
            kind,
            bytes: pack_buffer(table, &header, kind),
        })
        .collect();
    StageUpload {
        plan,
        header,
        buffers,
    }
}

/// Packs one buffer of `table`.
#[must_use]
pub fn pack_buffer(table: &PixelTable, header: &StageGpuHeader, kind: StageBufferKind) -> Vec<u8> {
    match kind {
        StageBufferKind::Header => header.pack(),
        StageBufferKind::Pos => {
            let mut w = Writer::with_capacity(table.pos.len().max(1) * 16);
            for p in table.pos.iter() {
                w.f32s(p);
            }
            w.non_empty(16)
        }
        StageBufferKind::Topo => {
            let mut w = Writer::with_capacity(table.topo.len().max(1) * 16);
            for t in table.topo.iter() {
                for &x in t {
                    w.u32(x);
                }
            }
            w.non_empty(16)
        }
        StageBufferKind::Emitters => {
            let mut w = Writer::with_capacity(table.emitters.len().max(1) * EMITTER_STRIDE);
            for e in &table.emitters {
                pack_emitter(&mut w, e);
            }
            w.non_empty(EMITTER_STRIDE)
        }
        StageBufferKind::Strands => {
            let mut w = Writer::with_capacity(table.strands.len().max(1) * STRAND_STRIDE);
            for s in &table.strands {
                pack_strand(&mut w, s);
            }
            w.non_empty(STRAND_STRIDE)
        }
        StageBufferKind::StrandList => {
            let mut w = Writer::with_capacity(table.strand_list.len().max(1) * 4);
            for &i in &table.strand_list {
                w.u32(i);
            }
            w.non_empty(4)
        }
        StageBufferKind::Lens => {
            let rows = per_pixel_rows(table);
            let mut w = Writer::with_capacity(rows.max(1) * 16);
            for p in 0..rows {
                if p < table.len as usize {
                    w.f32s(&table.lens(p));
                } else {
                    w.f32s(&[0.0; 4]);
                }
            }
            w.non_empty(16)
        }
        StageBufferKind::PixelU => {
            let rows = per_pixel_rows(table);
            let mut w = Writer::with_capacity(rows.max(1) * 4);
            for p in 0..rows {
                let p = u32::try_from(p).unwrap_or(u32::MAX);
                w.f32s(&[if p < table.len {
                    unit_coord(p, table.len)
                } else {
                    0.0
                }]);
            }
            w.non_empty(4)
        }
    }
}

/// Rows of the per-pixel arrays: `padded_len` (the `pos` / `topo` columns' length).
fn per_pixel_rows(table: &PixelTable) -> usize {
    (table.padded_len as usize).max(table.pos.len())
}

fn pack_emitter(w: &mut Writer, e: &EmitterRange) {
    for x in [
        e.first,
        e.len,
        e.node_count,
        e.strand_first,
        e.strand_count,
        e.native_w,
        e.native_h,
        e.kind,
    ] {
        w.u32(x);
    }
    w.f32s(&e.bounds_min);
    w.f32s(&e.bounds_max);
    w.f32s(&e.centroid);
    for x in [e.id_lo, e.id_hi, 0, 0] {
        w.u32(x);
    }
}

fn pack_strand(w: &mut Writer, s: &StrandRange) {
    w.u32(s.emitter);
    w.u32(s.first);
    w.u32(s.len);
    w.0.extend_from_slice(&s.stride.to_le_bytes());
    w.u32(s.list_offset);
    w.u32(s.closed);
    w.u32(0);
    w.u32(0);
}

fn len_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

struct Writer(Vec<u8>);

impl Writer {
    fn with_capacity(n: usize) -> Self {
        Self(Vec::with_capacity(n))
    }
    fn u32(&mut self, x: u32) {
        self.0.extend_from_slice(&x.to_le_bytes());
    }
    fn u64(&mut self, x: u64) {
        self.0.extend_from_slice(&x.to_le_bytes());
    }
    fn f32s(&mut self, xs: &[f32]) {
        for x in xs {
            self.0.extend_from_slice(&x.to_le_bytes());
        }
    }
    /// The bytes, or one zeroed element of `stride` bytes if empty.
    fn non_empty(mut self, stride: usize) -> Vec<u8> {
        if self.0.is_empty() {
            self.0.resize(stride, 0);
        }
        self.0
    }
}

/// Failure of a [`StageGpuSink`].
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum StageGpuError {
    /// A partial upload arrived but the device holds no full upload to patch.
    #[error("partial stage upload without a prior full upload")]
    NoBase,
    /// A partial upload would change a buffer's size (contract violation).
    #[error("{0:?} changed size in a geometry-only upload")]
    SizeChanged(StageBufferKind),
    /// The device rejected the upload (M1d detail).
    #[error("device error: {0}")]
    Device(String),
}

/// Where a [`StageUpload`] goes. M1d implements this on its `GpuContext` (Compiler thread or
/// a GPU thread, never Render/Output). Implementations must apply every buffer of the upload
/// or none.
pub trait StageGpuSink {
    /// Versions currently resident (`None` before the first full upload).
    fn resident(&self) -> Option<(TopologyVersion, GeometryVersion)>;

    /// Applies `upload`.
    ///
    /// # Errors
    /// [`StageGpuError`] if the upload violates the contract or the device fails.
    fn apply(&mut self, upload: &StageUpload) -> Result<(), StageGpuError>;
}

/// CPU mirror of bind group 1: the reference implementation of [`StageGpuSink`], used by
/// tests, the headless engine and `lux-recv`-style tooling.
#[derive(Clone, Debug, Default)]
pub struct CpuStageMirror {
    /// Resident buffers.
    pub buffers: BTreeMap<StageBufferKind, Vec<u8>>,
    resident: Option<(TopologyVersion, GeometryVersion)>,
    /// Number of buffer writes performed (tests assert the fast path writes 3).
    pub writes: u64,
}

impl StageGpuSink for CpuStageMirror {
    fn resident(&self) -> Option<(TopologyVersion, GeometryVersion)> {
        self.resident
    }

    fn apply(&mut self, upload: &StageUpload) -> Result<(), StageGpuError> {
        match upload.plan {
            StageUploadPlan::Unchanged => return Ok(()),
            StageUploadPlan::GeometryOnly => {
                if self.resident.is_none() {
                    return Err(StageGpuError::NoBase);
                }
                for b in &upload.buffers {
                    let old = self.buffers.get(&b.kind).map(Vec::len);
                    if b.kind != StageBufferKind::Header && old != Some(b.bytes.len()) {
                        return Err(StageGpuError::SizeChanged(b.kind));
                    }
                }
            }
            StageUploadPlan::Full => self.buffers.clear(),
        }
        for b in &upload.buffers {
            self.buffers.insert(b.kind, b.bytes.clone());
            self.writes += 1;
        }
        self.resident = Some((upload.header.topo_version, upload.header.geom_version));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::compile::StageCompiler;
    use crate::test_util::{line, matrix, stage};

    fn f32_at(b: &[u8], off: usize) -> f32 {
        f32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }
    fn u32_at(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    #[test]
    fn full_upload_layout_golden() {
        let s = stage(vec![line(1, "A", 3, 1, &[]), matrix(2, "M", 2, 4, 2)]);
        let c = StageCompiler::default().compile(&s);
        let t = &c.rt.table;
        let up = pack_upload(t, None);
        assert_eq!(up.plan, StageUploadPlan::Full);
        let kinds: Vec<_> = up.buffers.iter().map(|b| b.kind).collect();
        assert_eq!(kinds, StageBufferKind::ALL);
        let get = |k| &up.buffers.iter().find(|b| b.kind == k).unwrap().bytes;
        let h = get(StageBufferKind::Header);
        assert_eq!(h.len(), HEADER_SIZE);
        assert_eq!(u32_at(h, 0), STAGE_GPU_LAYOUT_VERSION);
        assert_eq!(u32_at(h, 4), 11);
        assert_eq!(u32_at(h, 8), 64);
        assert_eq!(u32_at(h, 12), 2);
        assert_eq!(get(StageBufferKind::Pos).len(), 64 * 16);
        assert_eq!(get(StageBufferKind::Topo).len(), 64 * 16);
        assert_eq!(get(StageBufferKind::Emitters).len(), 2 * EMITTER_STRIDE);
        assert_eq!(
            get(StageBufferKind::Strands).len(),
            t.strands.len().max(1) * STRAND_STRIDE
        );
        // Pixel 0 position and topology round-trip.
        let pos = get(StageBufferKind::Pos);
        for (k, v) in t.pos[0].iter().enumerate() {
            assert_eq!(f32_at(pos, 4 * k).to_bits(), v.to_bits());
        }
        let topo = get(StageBufferKind::Topo);
        for (k, v) in t.topo[0].iter().enumerate() {
            assert_eq!(u32_at(topo, 4 * k), *v);
        }
        // Emitter 1 fields at their documented offsets.
        let em = get(StageBufferKind::Emitters);
        let e1 = &t.emitters[1];
        assert_eq!(u32_at(em, EMITTER_STRIDE), e1.first);
        assert_eq!(u32_at(em, EMITTER_STRIDE + 4), e1.len);
        assert_eq!(
            f32_at(em, EMITTER_STRIDE + 64).to_bits(),
            e1.centroid[0].to_bits()
        );
        assert_eq!(u32_at(em, EMITTER_STRIDE + 80), e1.id_lo);
        // Header bounds and normalisation constants (the VM's, bit for bit).
        for k in 0..3 {
            assert_eq!(f32_at(h, 48 + 4 * k).to_bits(), t.bounds.min[k].to_bits());
            assert_eq!(f32_at(h, 64 + 4 * k).to_bits(), t.bounds.max[k].to_bits());
            assert_eq!(f32_at(h, 80 + 4 * k).to_bits(), t.norm_span(k).1.to_bits());
        }
        // Derived topology columns: the VM's values, zero padding.
        let lens = get(StageBufferKind::Lens);
        let pu = get(StageBufferKind::PixelU);
        assert_eq!(lens.len(), 64 * 16);
        assert_eq!(pu.len(), 64 * 4);
        for p in 0..64usize {
            let want = if p < 11 { t.lens(p) } else { [0.0; 4] };
            for (k, w) in want.iter().enumerate() {
                assert_eq!(f32_at(lens, 16 * p + 4 * k).to_bits(), w.to_bits());
            }
            let u = if p < 11 {
                unit_coord(p as u32, 11)
            } else {
                0.0
            };
            assert_eq!(f32_at(pu, 4 * p).to_bits(), u.to_bits());
        }
        for k in StageBufferKind::ALL {
            assert_eq!(StageBufferKind::from_binding(k.binding()), Some(k));
            assert_eq!(get(k).len() % k.stride(), 0, "{k:?}");
        }
    }

    #[test]
    fn degenerate_axis_normalises_to_half() {
        // A line along x: y and z extents are 0, so `inv_extent` is 0 there.
        let c = StageCompiler::default().compile(&stage(vec![line(1, "A", 5, 1, &[])]));
        let t = &c.rt.table;
        let h = StageGpuHeader::of(t);
        assert!(h.inv_extent[0] > 0.0);
        assert_eq!(h.inv_extent[1], 0.0);
        assert_eq!(h.inv_extent[2], 0.0);
        assert_eq!(crate::norm_coord(t.pos[2][1], t.norm_span(1)), 0.5);
        assert_eq!(h.pack().len(), HEADER_SIZE);
    }

    #[test]
    fn geometry_only_edit_uploads_three_buffers_in_place() {
        let a = line(1, "A", 10, 1, &[]);
        let s1 = stage(vec![a.clone()]);
        let mut moved = a;
        moved.transform.translation[0] += 1.0;
        let s2 = stage(vec![moved]);
        let mut comp = StageCompiler::default();
        let (c1, c2) = (comp.compile(&s1), comp.compile(&s2));
        let mut dev = CpuStageMirror::default();
        dev.apply(&pack_upload(&c1.rt.table, dev.resident()))
            .unwrap();
        assert_eq!(dev.writes, 8);
        let topo_before = dev.buffers[&StageBufferKind::Topo].clone();
        let up = pack_upload(&c2.rt.table, dev.resident());
        assert_eq!(up.plan, StageUploadPlan::GeometryOnly);
        dev.apply(&up).unwrap();
        assert_eq!(dev.writes, 11);
        assert_eq!(dev.buffers[&StageBufferKind::Topo], topo_before);
        let pos = &dev.buffers[&StageBufferKind::Pos];
        assert_eq!(f32_at(pos, 0).to_bits(), c2.rt.table.pos[0][0].to_bits());
        // Same table again: nothing.
        let up = pack_upload(&c2.rt.table, dev.resident());
        assert_eq!(up.plan, StageUploadPlan::Unchanged);
        assert!(up.buffers.is_empty());
    }

    #[test]
    fn topology_edit_is_full() {
        let s1 = stage(vec![line(1, "A", 10, 1, &[])]);
        let s2 = stage(vec![line(1, "A", 11, 1, &[])]);
        let mut comp = StageCompiler::default();
        let (c1, c2) = (comp.compile(&s1), comp.compile(&s2));
        let mut dev = CpuStageMirror::default();
        dev.apply(&pack_upload(&c1.rt.table, None)).unwrap();
        assert_eq!(
            pack_upload(&c2.rt.table, dev.resident()).plan,
            StageUploadPlan::Full
        );
    }

    #[test]
    fn partial_without_base_is_rejected_and_empty_table_packs() {
        let c = StageCompiler::default().compile(&stage(vec![]));
        let mut up = pack_upload(&c.rt.table, None);
        assert!(up.buffers.iter().all(|b| !b.bytes.is_empty()));
        up.plan = StageUploadPlan::GeometryOnly;
        assert_eq!(
            CpuStageMirror::default().apply(&up),
            Err(StageGpuError::NoBase)
        );
    }
}
