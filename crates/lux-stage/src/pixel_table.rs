//! The PixelTable (03 §8): per-pixel SoA columns plus per-emitter / per-strand tables.
//!
//! Order is emitter order, then wire order (03 K3, SC-03-2): the pixels of an emitter are
//! contiguous, in strictly increasing wire index; hidden nodes have no row. Positions are world
//! coordinates, right-handed, Y up, metres, +Z toward the audience (03 §3, SC-03-3).
//!
//! M0 builds the full CPU table on every compile (no geometry fast path, no remap, no GPU
//! upload, no normals/emitter classes; 03 §21 M0).

use std::collections::HashMap;
use std::sync::Arc;

use lux_core::Diagnostic;
use lux_core::mem::AlignedBuf;
use lux_model::doc::stage::{EmitterId, Prop, Stage, Transform3};
use smallvec::SmallVec;

use crate::geometry::{PropGeometry, StringSpan};
use crate::hash::{StableHasher, emitter_hash, mix64};
use crate::transform::{Affine3, resolve_assemblies};

/// Topology version: changes when N, order or identity of pixels changes.
///
/// A content hash cut to [`VERSION_BITS`] bits (see [`version_of`]).
pub type TopologyVersion = u64;
/// Geometry version: changes when any position changes.
///
/// A content hash cut to [`VERSION_BITS`] bits (see [`version_of`]).
pub type GeometryVersion = u64;

/// Width of [`TopologyVersion`] and [`GeometryVersion`]. Versions travel as JSON numbers
/// (`stage.layout`, `stage.emitters`, `Conflict` details, 06 C-5) and clients send them back
/// for stale checks; 53 bits round-trip exactly through an IEEE-754 double (a JavaScript
/// `number`), so a version read in the Studio compares equal on the engine.
pub const VERSION_BITS: u32 = 53;

/// The version for a finished content hash: its low [`VERSION_BITS`] bits.
#[must_use]
pub const fn version_of(hash: u64) -> u64 {
    hash & ((1 << VERSION_BITS) - 1)
}

/// `PixelTable::flags` bits (03 §8.1 `PixelFlags`).
pub mod pixel_flags {
    /// Position interpolated (scan import, M5).
    pub const INTERPOLATED: u8 = 1 << 0;
    /// Fixture colour cell (M3).
    pub const FIXTURE_CELL: u8 = 1 << 1;
    /// Low-confidence position (scan import, M5).
    pub const LOW_CONFIDENCE: u8 = 1 << 2;
    /// Another pixel has bit-identical world coordinates.
    pub const DUPLICATE_POS: u8 = 1 << 3;
}

/// `topo[i][2]` of a pixel that belongs to no strand (never produced by M0 generators).
pub const STRAND_NONE: u32 = u32::MAX;
/// Column length granularity (03 §8.1: CPU SIMD lanes, GPU workgroups).
pub const PAD_TO: u32 = 64;

/// Axis-aligned bounding box (metres).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Aabb {
    /// Minimum corner.
    pub min: [f32; 3],
    /// Maximum corner.
    pub max: [f32; 3],
}

impl Aabb {
    fn grow(acc: &mut Option<Self>, p: [f32; 3]) {
        match acc {
            None => *acc = Some(Self { min: p, max: p }),
            Some(b) => {
                for (k, v) in p.iter().enumerate() {
                    b.min[k] = b.min[k].min(*v);
                    b.max[k] = b.max[k].max(*v);
                }
            }
        }
    }

    /// True if `p` lies inside (inclusive).
    #[must_use]
    pub fn contains(&self, p: [f32; 3]) -> bool {
        (0..3).all(|k| self.min[k] <= p[k] && p[k] <= self.max[k])
    }
}

/// Contiguous wire run of an emitter mapped to PixelTable rows (03 §6.1).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct WireRun {
    /// First wire node.
    pub wire_first: u32,
    /// Length.
    pub len: u32,
    /// First global pixel index.
    pub pixel_first: u32,
}

/// Wire node → pixel/gap mapping of one emitter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WireLayout {
    /// Wire nodes including hidden.
    pub node_count: u32,
    /// Runs sorted by `wire_first`; gaps between runs are hidden nodes.
    pub runs: SmallVec<[WireRun; 4]>,
    /// The emitter's physical strings in wire order (what `PortRun::String` indexes).
    pub strings: SmallVec<[StringSpan; 4]>,
}

impl WireLayout {
    /// Pixel of wire node `w`, or `None` if hidden / out of range.
    #[must_use]
    pub fn pixel_of(&self, w: u32) -> Option<u32> {
        let k = self.runs.partition_point(|r| r.wire_first + r.len <= w);
        self.runs
            .get(k)
            .filter(|r| r.wire_first <= w)
            .map(|r| r.pixel_first + (w - r.wire_first))
    }
}

/// Per-emitter row range and metadata (03 §8.1, GPU-compatible layout).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct EmitterRange {
    /// First pixel.
    pub first: u32,
    /// Pixel count.
    pub len: u32,
    /// Wire nodes incl. hidden.
    pub node_count: u32,
    /// First strand index.
    pub strand_first: u32,
    /// Strand count.
    pub strand_count: u32,
    /// Native buffer width.
    pub native_w: u32,
    /// Native buffer height.
    pub native_h: u32,
    /// 0 prop, 1 fixture.
    pub kind: u32,
    /// Bounds min (w unused).
    pub bounds_min: [f32; 4],
    /// Bounds max.
    pub bounds_max: [f32; 4],
    /// Centroid.
    pub centroid: [f32; 4],
    /// Hash of the emitter id, low half (PropRand).
    pub id_lo: u32,
    /// High half.
    pub id_hi: u32,
    /// Padding.
    pub _pad: [u32; 2],
}

impl EmitterRange {
    /// One past the last pixel.
    #[must_use]
    pub const fn end(&self) -> u32 {
        self.first + self.len
    }
}

/// Global strand table entry (03 §8.1).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct StrandRange {
    /// Emitter index.
    pub emitter: u32,
    /// First pixel in visual order.
    pub first: u32,
    /// Pixels (hidden excluded).
    pub len: u32,
    /// ±1 for contiguous strands; 0 → use `strand_list`.
    pub stride: i32,
    /// Offset into `PixelTable::strand_list` when `stride == 0`.
    pub list_offset: u32,
    /// 1 = ring.
    pub closed: u32,
    /// Padding.
    pub _pad: [u32; 2],
}

/// Per-pixel identity (emitter, wire node), CPU only.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct PixelIdentity {
    /// Emitter index.
    pub emitter: u32,
    /// Wire node.
    pub wire: u32,
}

/// The compiled pixel table. Immutable once built; published via `CompiledStage.rt`.
///
/// Per-pixel columns are `padded_len` long (multiple of 64, zero padding) and 64-byte aligned.
#[derive(Clone, Debug)]
pub struct PixelTable {
    /// Topology version.
    pub topo_version: TopologyVersion,
    /// Geometry version.
    pub geom_version: GeometryVersion,
    /// Pixel count N.
    pub len: u32,
    /// N rounded up to 64.
    pub padded_len: u32,
    /// World xyz (metres) + a per-pixel random value in `[0, 1)` in w, derived from the
    /// pixel's identity (stable when other props are added or removed).
    pub pos: AlignedBuf<[f32; 4]>,
    /// `[emitter_idx, prop_local wire index, strand_global, strand_index]`.
    pub topo: AlignedBuf<[u32; 4]>,
    /// Pixel flags ([`pixel_flags`]).
    pub flags: AlignedBuf<u8>,
    /// Emitters in `emitter_order`.
    pub emitters: Box<[EmitterRange]>,
    /// Global strands.
    pub strands: Box<[StrandRange]>,
    /// Pixel lists for non-contiguous strands.
    pub strand_list: Box<[u32]>,
    /// Bounds of all pixels (zero when empty).
    pub bounds: Aabb,
    /// Per-emitter wire layouts (for the patch).
    pub wire: Box<[WireLayout]>,
    /// Dense index → emitter id (non-RT).
    pub emitter_ids: Box<[EmitterId]>,
    /// Emitter id → dense index (non-RT).
    pub by_emitter: HashMap<EmitterId, u32>,
    /// Per-pixel identity (non-RT).
    pub identity: Box<[PixelIdentity]>,
    /// Per-pixel native buffer cell `(x, y)` of its emitter (non-RT, `len` long; buffer
    /// tables, 03 §9).
    pub native_xy: Box<[[u32; 2]]>,
}

/// `i / max(len − 1, 1)`: the unit coordinate of index `i` along `len` items (pixel u, prop u,
/// strand u). A quotient: the GPU backend never recomputes it (precision contract, M1d §5),
/// it reads the values the CPU computed with this function.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn unit_coord(i: u32, len: u32) -> f32 {
    i as f32 / len.saturating_sub(1).max(1) as f32
}

/// Normalised coordinate of `p` under `span = (min, 1/extent)` from
/// [`PixelTable::norm_span`]: `(p − min) · inv`, or `0.5` on a degenerate axis (`inv == 0`).
/// Only a subtraction and a multiplication (correctly rounded on both backends), so the
/// GPU evaluates it per pixel from the StageGpu header bit for bit (`lx_norm` in the WGSL
/// prelude).
#[must_use]
pub fn norm_coord(p: f32, span: (f32, f32)) -> f32 {
    let (min, inv) = span;
    if inv == 0.0 { 0.5 } else { (p - min) * inv }
}

impl PixelTable {
    /// Normalisation `(min, 1/extent)` of axis `k` (0 = x, 1 = y, 2 = z) for the `PosNorm*`
    /// pixel attributes; `(min, 0)` when the extent is at most 1 µm (degenerate axis). The
    /// single source of these constants for the CPU VM and the StageGpu header.
    #[must_use]
    pub fn norm_span(&self, k: usize) -> (f32, f32) {
        let (Some(&min), Some(&max)) = (self.bounds.min.get(k), self.bounds.max.get(k)) else {
            return (0.0, 0.0);
        };
        let ext = max - min;
        if ext > 1.0e-6 {
            (min, 1.0 / ext)
        } else {
            (min, 0.0)
        }
    }

    /// Topology-derived per-pixel lengths of pixel `p`: `[prop len, prop u, strand len,
    /// strand u]` (lengths default to 1 for an index outside the tables).
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn lens(&self, p: usize) -> [f32; 4] {
        let topo = self.topo.get(p).copied().unwrap_or([0; 4]);
        let plen = self.emitters.get(topo[0] as usize).map_or(1, |e| e.len);
        let slen = self.strands.get(topo[2] as usize).map_or(1, |s| s.len);
        [
            plen as f32,
            unit_coord(topo[1], plen),
            slen as f32,
            unit_coord(topo[3], slen),
        ]
    }

    /// A table without pixels or emitters (03 L12: valid, Frame size 0).
    #[must_use]
    pub fn empty() -> Self {
        let mut h = StableHasher::new();
        h.u32(0);
        let topo_version = version_of(h.finish());
        Self {
            topo_version,
            geom_version: version_of(StableHasher::new().u64(topo_version).finish()),
            len: 0,
            padded_len: 0,
            pos: AlignedBuf::filled(0, [0.0; 4]),
            topo: AlignedBuf::filled(0, [0; 4]),
            flags: AlignedBuf::filled(0, 0),
            emitters: Box::new([]),
            strands: Box::new([]),
            strand_list: Box::new([]),
            bounds: Aabb::default(),
            wire: Box::new([]),
            emitter_ids: Box::new([]),
            by_emitter: HashMap::new(),
            identity: Box::new([]),
            native_xy: Box::new([]),
        }
    }

    /// Number of pixels.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.len
    }

    /// True if there are no pixels.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Dense index of an emitter present in the table.
    #[must_use]
    pub fn emitter_index(&self, e: &EmitterId) -> Option<u32> {
        self.by_emitter.get(e).copied()
    }

    /// Row range and metadata of an emitter present in the table.
    #[must_use]
    pub fn emitter(&self, e: &EmitterId) -> Option<&EmitterRange> {
        self.emitter_index(e)
            .and_then(|i| self.emitters.get(i as usize))
    }

    /// World position of pixel `i`.
    #[must_use]
    pub fn position(&self, i: u32) -> Option<[f32; 3]> {
        (i < self.len)
            .then(|| self.pos.get(i as usize))
            .flatten()
            .map(|p| [p[0], p[1], p[2]])
    }
}

/// Emitters that own PixelTable rows, in table order: `stage.emitter_order` filtered to existing,
/// enabled props (first occurrence wins), then enabled props missing from the list in id order
/// (03 K3).
#[must_use]
pub fn effective_emitter_order(stage: &Stage) -> Vec<EmitterId> {
    let mut seen = std::collections::HashSet::with_capacity(stage.props.len());
    let mut out = Vec::with_capacity(stage.props.len());
    let enabled = |e: &EmitterId| match e {
        EmitterId::Prop(id) => stage.props.get(id).is_some_and(|p| p.enabled),
        EmitterId::Fixture(_) => false,
    };
    for e in &stage.emitter_order {
        if enabled(e) && seen.insert(*e) {
            out.push(*e);
        }
    }
    for (id, p) in &stage.props {
        let e = EmitterId::Prop(*id);
        if p.enabled && seen.insert(e) {
            out.push(e);
        }
    }
    out
}

/// World transform `T · R · S` in double precision (03 §3).
#[derive(Copy, Clone, Debug)]
pub(crate) struct WorldTransform {
    t: [f64; 3],
    q: [f64; 4],
    s: [f64; 3],
}

impl WorldTransform {
    /// Validates and normalises a document transform.
    pub(crate) fn new(x: &Transform3) -> Result<Self, String> {
        let all_finite = x
            .translation
            .iter()
            .chain(&x.rotation)
            .chain(&x.scale)
            .all(|c| c.is_finite());
        if !all_finite {
            return Err("transform has a non-finite component".to_owned());
        }
        if let Some(s) = x.scale.iter().find(|s| s.abs() < 1e-6) {
            return Err(format!("scale component {s} is smaller than 1e-6"));
        }
        let q = x.rotation.map(f64::from);
        let norm = q.iter().map(|c| c * c).sum::<f64>().sqrt();
        if norm.is_nan() || norm <= 1e-9 {
            return Err("rotation quaternion has zero length".to_owned());
        }
        Ok(Self {
            t: x.translation.map(f64::from),
            q: q.map(|c| c / norm),
            s: x.scale.map(f64::from),
        })
    }

    /// Maps a local point to world coordinates through an assembly chain (double precision
    /// throughout, one rounding to `f32` at the end).
    pub(crate) fn apply_chained(&self, chain: Option<&Affine3>, p: [f32; 3]) -> [f32; 3] {
        match chain {
            None => self.apply(p),
            Some(c) => c.apply(self.apply64(p)).map(|v| v as f32),
        }
    }

    /// Maps a local point to the prop's parent space in double precision.
    pub(crate) fn apply64(&self, p: [f32; 3]) -> [f64; 3] {
        let v = [
            f64::from(p[0]) * self.s[0],
            f64::from(p[1]) * self.s[1],
            f64::from(p[2]) * self.s[2],
        ];
        let [qx, qy, qz, qw] = self.q;
        let u = [qx, qy, qz];
        let cross = |a: [f64; 3], b: [f64; 3]| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let t = cross(u, v).map(|c| 2.0 * c);
        let ut = cross(u, t);
        [0, 1, 2].map(|k| v[k] + qw * t[k] + ut[k] + self.t[k])
    }

    /// Maps a local point to world coordinates.
    pub(crate) fn apply(&self, p: [f32; 3]) -> [f32; 3] {
        let v = [
            f64::from(p[0]) * self.s[0],
            f64::from(p[1]) * self.s[1],
            f64::from(p[2]) * self.s[2],
        ];
        let [qx, qy, qz, qw] = self.q;
        let u = [qx, qy, qz];
        let cross = |a: [f64; 3], b: [f64; 3]| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        // v' = v + w·t + u × t with t = 2 (u × v).
        let t = cross(u, v).map(|c| 2.0 * c);
        let ut = cross(u, t);
        let mut out = [0.0f32; 3];
        for k in 0..3 {
            let world = v[k] + qw * t[k] + ut[k] + self.t[k];
            // Rounding to f32 is the storage precision of the table.
            out[k] = world as f32;
        }
        out
    }
}

/// Per-pixel seed in `[0, 1)` from the pixel identity.
fn pixel_seed(emitter_hash: u64, wire: u32) -> f32 {
    let h = mix64(emitter_hash ^ u64::from(wire).wrapping_mul(0x9e37_79b9_7f4a_7c15));
    // 24 high bits → exactly representable in f32.
    (h >> 40) as f32 * (1.0 / 16_777_216.0)
}

fn round_up(n: u32, to: u32) -> u32 {
    n.div_ceil(to).saturating_mul(to)
}

fn prop_target(e: &EmitterId) -> String {
    match e {
        EmitterId::Prop(id) => format!("/stage/props/{id}"),
        EmitterId::Fixture(id) => format!("/stage/fixtures/{id}"),
    }
}

/// Compiles the PixelTable from the stage and per-prop wire-order geometry (03 §8.3), as
/// returned by [`prop_geometry`](crate::geometry::prop_geometry).
///
/// An enabled prop without an entry in `geometry` (its generator failed; the caller reports
/// that) or with an invalid transform (`S0111`) keeps its emitter slot with zero pixels, so
/// patches stay aligned. Non-finite world positions hide the node (`S0110`). Above
/// `max_pixels` a warning is reported; above twice that (or `i32::MAX` pixels) the result is an
/// empty table with error `S0001`.
#[must_use]
pub fn compile_pixel_table(
    stage: &Stage,
    geometry: &HashMap<EmitterId, Arc<PropGeometry>>,
) -> (PixelTable, Vec<Diagnostic>) {
    let mut diags = Vec::new();
    let order = effective_emitter_order(stage);

    struct Build<'a> {
        id: EmitterId,
        prop: &'a Prop,
        geom: Option<&'a PropGeometry>,
        xf: Option<WorldTransform>,
        chain: Option<Affine3>,
    }
    let assemblies = resolve_assemblies(&stage.assemblies);
    for e in &assemblies.errors {
        diags.push(
            Diagnostic::error(e.code(), format!("{e}; its props use their own transforms"))
                .with_target(format!("/stage/assemblies/{}", e.assembly())),
        );
    }
    let mut builds = Vec::with_capacity(order.len());
    let mut total: u64 = 0;
    for id in order {
        let EmitterId::Prop(pid) = id else { continue };
        let Some(prop) = stage.props.get(&pid) else {
            continue;
        };
        let geom = geometry.get(&id).map(Arc::as_ref);
        let xf = match WorldTransform::new(&prop.transform) {
            Ok(xf) => Some(xf),
            Err(msg) => {
                diags.push(
                    Diagnostic::error(
                        "S0111",
                        format!("prop {:?}: {msg}; the prop has no pixels", prop.name),
                    )
                    .with_target(format!("{}/transform", prop_target(&id))),
                );
                None
            }
        };
        let chain = match prop.parent {
            None => None,
            Some(a) => match assemblies.world.get(&a) {
                Some(m) => Some(*m),
                None => {
                    diags.push(
                        Diagnostic::warning(
                            "S0131",
                            format!(
                                "prop {:?}: parent assembly {a} is missing or invalid; \
                                 the prop is placed by its own transform",
                                prop.name
                            ),
                        )
                        .with_target(format!("{}/parent", prop_target(&id))),
                    );
                    None
                }
            },
        };
        if let (Some(g), Some(_)) = (geom, xf) {
            total += u64::from(g.visible_count());
        }
        builds.push(Build {
            id,
            prop,
            geom,
            xf,
            chain,
        });
    }

    let soft = u64::from(stage.settings.max_pixels.max(1));
    let hard = (2 * soft).min(i32::MAX as u64);
    if total > hard {
        diags.push(
            Diagnostic::error(
                "S0001",
                format!(
                    "the stage has {total} pixels, above the hard limit of {hard} \
                     (2 × settings.max_pixels); no pixels are compiled"
                ),
            )
            .with_target("/stage/settings/max_pixels"),
        );
        return (PixelTable::empty(), diags);
    }
    if total > soft {
        diags.push(
            Diagnostic::warning(
                "S0001",
                format!("the stage has {total} pixels, above settings.max_pixels = {soft}"),
            )
            .with_target("/stage/settings/max_pixels"),
        );
    }

    let cap = usize::try_from(total).unwrap_or(0);
    let mut pos: Vec<[f32; 4]> = Vec::with_capacity(cap);
    let mut topo: Vec<[u32; 4]> = Vec::with_capacity(cap);
    let mut identity: Vec<PixelIdentity> = Vec::with_capacity(cap);
    let mut native_xy: Vec<[u32; 2]> = Vec::with_capacity(cap);
    let mut emitters = Vec::with_capacity(builds.len());
    let mut emitter_ids = Vec::with_capacity(builds.len());
    let mut by_emitter = HashMap::with_capacity(builds.len());
    let mut wire = Vec::with_capacity(builds.len());
    let mut strands: Vec<StrandRange> = Vec::new();
    let mut strand_list: Vec<u32> = Vec::new();
    let mut bounds: Option<Aabb> = None;
    let mut wire_to_pixel: Vec<u32> = Vec::new();

    for (e_idx, b) in builds.iter().enumerate() {
        let e_idx = u32::try_from(e_idx).unwrap_or(u32::MAX);
        let first = pixel_count(&pos);
        let ehash = emitter_hash(&b.id);
        let mut layout = WireLayout::default();
        let mut range = EmitterRange {
            first,
            kind: 0,
            id_lo: ehash as u32,
            id_hi: (ehash >> 32) as u32,
            strand_first: u32::try_from(strands.len()).unwrap_or(u32::MAX),
            ..EmitterRange::default()
        };
        if let Some(g) = b.geom {
            range.node_count = g.node_count;
            range.native_w = g.native.w;
            range.native_h = g.native.h;
            layout.node_count = g.node_count;
            layout.strings = g.strings.clone();
        }
        if let (Some(g), Some(xf)) = (b.geom, b.xf) {
            wire_to_pixel.clear();
            wire_to_pixel.resize(g.node_count as usize, u32::MAX);
            let mut ebounds: Option<Aabb> = None;
            let mut sum = [0.0f64; 3];
            let mut non_finite = 0u32;
            for w in 0..g.node_count {
                let local = g.local_pos[w as usize];
                if local.iter().any(|c| c.is_nan()) {
                    continue;
                }
                let p = xf.apply_chained(b.chain.as_ref(), local);
                if !p.iter().all(|c| c.is_finite()) {
                    non_finite += 1;
                    continue;
                }
                let k = pixel_count(&pos);
                wire_to_pixel[w as usize] = k;
                pos.push([p[0], p[1], p[2], pixel_seed(ehash, w)]);
                topo.push([e_idx, w, STRAND_NONE, 0]);
                identity.push(PixelIdentity {
                    emitter: e_idx,
                    wire: w,
                });
                native_xy.push(g.native.xy.get(w as usize).copied().unwrap_or([0, 0]));
                Aabb::grow(&mut ebounds, p);
                Aabb::grow(&mut bounds, p);
                for k in 0..3 {
                    sum[k] += f64::from(p[k]);
                }
                match layout.runs.last_mut() {
                    Some(r) if r.wire_first + r.len == w && r.pixel_first + r.len == k => {
                        r.len += 1;
                    }
                    _ => layout.runs.push(WireRun {
                        wire_first: w,
                        len: 1,
                        pixel_first: k,
                    }),
                }
            }
            if non_finite > 0 {
                diags.push(
                    Diagnostic::warning(
                        "S0110",
                        format!(
                            "prop {:?}: {non_finite} node(s) have a non-finite world position and are hidden",
                            b.prop.name
                        ),
                    )
                    .with_target(prop_target(&b.id)),
                );
            }
            range.len = pixel_count(&pos) - first;
            if let Some(eb) = ebounds {
                range.bounds_min = [eb.min[0], eb.min[1], eb.min[2], 0.0];
                range.bounds_max = [eb.max[0], eb.max[1], eb.max[2], 0.0];
                let n = f64::from(range.len.max(1));
                range.centroid = [
                    (sum[0] / n) as f32,
                    (sum[1] / n) as f32,
                    (sum[2] / n) as f32,
                    0.0,
                ];
            }
            // Strands (03 §8.3 step 5).
            for s in &g.strands {
                let sg = u32::try_from(strands.len()).unwrap_or(u32::MAX);
                let px: SmallVec<[u32; 64]> = s
                    .nodes
                    .iter()
                    .filter_map(|w| wire_to_pixel.get(w as usize).copied())
                    .filter(|&p| p != u32::MAX)
                    .collect();
                for (k, &p) in px.iter().enumerate() {
                    if let Some(t) = topo.get_mut(p as usize) {
                        t[2] = sg;
                        t[3] = u32::try_from(k).unwrap_or(u32::MAX);
                    }
                }
                let stride = strand_stride(&px);
                let list_offset = if stride == 0 {
                    let off = u32::try_from(strand_list.len()).unwrap_or(u32::MAX);
                    strand_list.extend_from_slice(&px);
                    off
                } else {
                    0
                };
                strands.push(StrandRange {
                    emitter: e_idx,
                    first: px.first().copied().unwrap_or(first),
                    len: u32::try_from(px.len()).unwrap_or(u32::MAX),
                    stride,
                    list_offset,
                    closed: u32::from(s.closed),
                    _pad: [0; 2],
                });
            }
        }
        range.strand_count = u32::try_from(strands.len()).unwrap_or(u32::MAX) - range.strand_first;
        by_emitter.insert(b.id, e_idx);
        emitter_ids.push(b.id);
        emitters.push(range);
        wire.push(layout);
    }

    let n = pixel_count(&pos);
    let padded = round_up(n, PAD_TO);
    let mut pos_col = AlignedBuf::filled(padded as usize, [0.0f32; 4]);
    pos_col[..pos.len()].copy_from_slice(&pos);
    let mut topo_col = AlignedBuf::filled(padded as usize, [0u32; 4]);
    topo_col[..topo.len()].copy_from_slice(&topo);
    let mut flags_col = AlignedBuf::filled(padded as usize, 0u8);
    mark_duplicates(&pos, &mut flags_col);

    // Versions (03 §8.3 step 7).
    let mut h = StableHasher::new();
    h.u32(n);
    for ((id, r), wl) in emitter_ids.iter().zip(&emitters).zip(&wire) {
        h.emitter(id).u32(r.node_count).u32(r.first).u32(r.len);
        for run in &wl.runs {
            h.u32(run.wire_first).u32(run.len).u32(run.pixel_first);
        }
        for s in &wl.strings {
            h.u32(s.first_node).u32(s.len);
        }
    }
    for s in &strands {
        h.u32(s.emitter)
            .u32(s.first)
            .u32(s.len)
            .i32(s.stride)
            .u32(s.list_offset)
            .u32(s.closed);
    }
    for &p in &strand_list {
        h.u32(p);
    }
    let topo_version = version_of(h.finish());
    let mut g = StableHasher::new();
    g.u64(topo_version);
    for p in &pos {
        g.f32(p[0]).f32(p[1]).f32(p[2]);
    }
    let geom_version = version_of(g.finish());

    let table = PixelTable {
        topo_version,
        geom_version,
        len: n,
        padded_len: padded,
        pos: pos_col,
        topo: topo_col,
        flags: flags_col,
        emitters: emitters.into(),
        strands: strands.into(),
        strand_list: strand_list.into(),
        bounds: bounds.unwrap_or_default(),
        wire: wire.into(),
        emitter_ids: emitter_ids.into(),
        by_emitter,
        identity: identity.into(),
        native_xy: native_xy.into(),
    };
    (table, diags)
}

fn pixel_count<T>(v: &[T]) -> u32 {
    // The hard limit check above keeps every count below i32::MAX.
    u32::try_from(v.len()).unwrap_or(u32::MAX)
}

/// ±1 when `px` is an arithmetic run with that step (single pixels count as +1), else 0.
fn strand_stride(px: &[u32]) -> i32 {
    if px.len() <= 1 {
        return 1;
    }
    let up = px.windows(2).all(|w| w[1] == w[0].wrapping_add(1));
    if up {
        return 1;
    }
    let down = px.windows(2).all(|w| w[0] == w[1].wrapping_add(1));
    if down { -1 } else { 0 }
}

/// Sets `DUPLICATE_POS` on every pixel whose world xyz equals another pixel's.
fn mark_duplicates(pos: &[[f32; 4]], flags: &mut [u8]) {
    let key = |p: &[f32; 4]| {
        // +0.0 and -0.0 are the same place.
        [p[0] + 0.0, p[1] + 0.0, p[2] + 0.0].map(f32::to_bits)
    };
    let mut first: HashMap<[u32; 3], usize> = HashMap::with_capacity(pos.len());
    for (i, p) in pos.iter().enumerate() {
        match first.get(&key(p)) {
            Some(&j) => {
                flags[i] |= pixel_flags::DUPLICATE_POS;
                flags[j] |= pixel_flags::DUPLICATE_POS;
            }
            None => {
                first.insert(key(p), i);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quaternion_rotation() {
        // 90° about +Y: +X → −Z.
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let xf = WorldTransform::new(&Transform3 {
            translation: [1.0, 2.0, 3.0],
            rotation: [0.0, s, 0.0, s],
            scale: [2.0, 1.0, 1.0],
        })
        .unwrap();
        let p = xf.apply([1.0, 0.0, 0.0]);
        assert!((p[0] - 1.0).abs() < 1e-6, "{p:?}");
        assert!((p[1] - 2.0).abs() < 1e-6);
        assert!((p[2] - 1.0).abs() < 1e-6, "{p:?}");
        // Unnormalised quaternions are normalised.
        let xf = WorldTransform::new(&Transform3 {
            rotation: [0.0, 0.0, 0.0, 5.0],
            ..Transform3::default()
        })
        .unwrap();
        assert_eq!(xf.apply([1.0, 2.0, 3.0]), [1.0, 2.0, 3.0]);
        assert!(
            WorldTransform::new(&Transform3 {
                scale: [1.0, 0.0, 1.0],
                ..Transform3::default()
            })
            .is_err()
        );
        assert!(
            WorldTransform::new(&Transform3 {
                rotation: [0.0; 4],
                ..Transform3::default()
            })
            .is_err()
        );
    }

    #[test]
    fn strides() {
        assert_eq!(strand_stride(&[]), 1);
        assert_eq!(strand_stride(&[7]), 1);
        assert_eq!(strand_stride(&[3, 4, 5]), 1);
        assert_eq!(strand_stride(&[5, 4, 3]), -1);
        assert_eq!(strand_stride(&[3, 5]), 0);
    }

    #[test]
    fn wire_layout_lookup() {
        let wl = WireLayout {
            node_count: 10,
            runs: [
                WireRun {
                    wire_first: 0,
                    len: 3,
                    pixel_first: 100,
                },
                WireRun {
                    wire_first: 5,
                    len: 5,
                    pixel_first: 103,
                },
            ]
            .into_iter()
            .collect(),
            strings: SmallVec::new(),
        };
        assert_eq!(wl.pixel_of(2), Some(102));
        assert_eq!(wl.pixel_of(3), None);
        assert_eq!(wl.pixel_of(5), Some(103));
        assert_eq!(wl.pixel_of(9), Some(107));
        assert_eq!(wl.pixel_of(10), None);
    }

    #[test]
    fn seeds_are_in_unit_interval() {
        for w in 0..1000 {
            let s = pixel_seed(0x1234_5678, w);
            assert!((0.0..1.0).contains(&s));
        }
    }

    use std::collections::HashSet;

    use lux_model::doc::stage::NodeRangeSet;
    use proptest::prelude::*;

    use crate::geometry::prop_geometry;
    use crate::test_util::{line, matrix, stage};

    fn compile(s: &Stage) -> (PixelTable, Vec<Diagnostic>) {
        let geometry = s
            .props
            .values()
            .filter_map(|p| Some((EmitterId::Prop(p.id), Arc::new(prop_geometry(p).ok()?))))
            .collect();
        compile_pixel_table(s, &geometry)
    }

    #[test]
    fn small_stage_layout() {
        let mut m = matrix(2, "m", 2, 4, 2); // 4 strands of 2, W=2, H=4
        m.transform.translation = [10.0, 0.0, 0.0];
        let mut l = line(1, "l", 5, 1, &[]);
        l.hidden_nodes = NodeRangeSet(std::iter::once(1..2).collect());
        l.reverse = true;
        let s = stage(vec![l, m]);
        let (t, d) = compile(&s);
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(t.len, 4 + 8);
        assert_eq!(t.padded_len, 64);
        assert_eq!(t.pos.len(), 64);
        assert_eq!(t.emitters.len(), 2);
        let e0 = t.emitters[0];
        assert_eq!((e0.first, e0.len, e0.node_count), (0, 4, 5));
        // Line reversed: wire 0 = model 4 (x = +0.4), model node 1 hidden → wire 3 hidden.
        assert_eq!(t.topo[0], [0, 0, 0, 3]);
        assert!((t.pos[0][0] - 0.4).abs() < 1e-6);
        assert_eq!(t.wire[0].runs.len(), 2);
        assert_eq!(t.wire[0].pixel_of(3), None);
        assert_eq!(t.wire[0].pixel_of(4), Some(3));
        // The strand keeps its visual direction (left → right) → stride −1.
        assert_eq!(t.strands[0].stride, -1);
        assert_eq!(t.strands[0].first, 3);
        assert_eq!(t.strands[0].len, 4);
        // Matrix: 4 strands of 2.
        let e1 = t.emitters[1];
        assert_eq!(
            (e1.first, e1.len, e1.strand_first, e1.strand_count),
            (4, 8, 1, 4)
        );
        assert_eq!((e1.native_w, e1.native_h), (2, 4));
        assert!(t.bounds.min[0] < 0.0 && t.bounds.max[0] > 10.0);
        // Padding is zero.
        assert!(t.pos[12..].iter().all(|p| *p == [0.0; 4]));
    }

    #[test]
    fn disabled_props_have_no_rows_and_invalid_transforms_keep_their_slot() {
        let mut a = line(1, "a", 3, 1, &[]);
        a.enabled = false;
        let mut b = line(2, "b", 3, 1, &[]);
        b.transform.scale = [0.0, 1.0, 1.0];
        let c = line(3, "c", 3, 1, &[]);
        let (t, d) = compile(&stage(vec![a, b, c]));
        assert_eq!(t.emitters.len(), 2);
        assert_eq!(t.emitters[0].len, 0);
        assert_eq!(t.emitters[0].node_count, 3);
        assert_eq!(t.len, 3);
        assert!(d.iter().any(|d| d.code == "S0111"));
    }

    #[test]
    fn pixel_limits() {
        let mut s = stage(vec![line(1, "a", 10, 1, &[])]);
        s.settings.max_pixels = 8;
        let (t, d) = compile(&s);
        assert_eq!(t.len, 10);
        assert!(d.iter().any(|d| d.code == "S0001" && !d.is_error()));
        s.settings.max_pixels = 4;
        let (t, d) = compile(&s);
        assert!(t.is_empty());
        assert!(d.iter().any(|d| d.code == "S0001" && d.is_error()));
    }

    #[test]
    fn duplicate_positions_are_flagged() {
        let s = stage(vec![line(1, "a", 3, 1, &[]), {
            let mut b = line(2, "b", 1, 1, &[]);
            b.transform.translation = [0.0, 1.0, 0.0]; // same as a's middle node
            b
        }]);
        let (t, _) = compile(&s);
        assert_eq!(t.flags[1], pixel_flags::DUPLICATE_POS);
        assert_eq!(t.flags[3], pixel_flags::DUPLICATE_POS);
        assert_eq!(t.flags[0], 0);
    }

    #[test]
    fn versions_track_topology_and_geometry() {
        let s1 = stage(vec![line(1, "a", 5, 1, &[]), line(2, "b", 5, 1, &[])]);
        let (t1, _) = compile(&s1);
        let mut s2 = s1.clone();
        if let Some(p) = s2.props.get_mut(&crate::test_util::pid(1)) {
            p.transform.translation[2] = 3.0;
        }
        let (t2, _) = compile(&s2);
        assert_eq!(t1.topo_version, t2.topo_version);
        assert_ne!(t1.geom_version, t2.geom_version);
        let mut s3 = s1.clone();
        s3.emitter_order = s3.emitter_order.iter().rev().copied().collect();
        let (t3, _) = compile(&s3);
        assert_ne!(t1.topo_version, t3.topo_version);
        let (t4, _) = compile(&s1);
        assert_eq!(
            (t1.topo_version, t1.geom_version),
            (t4.topo_version, t4.geom_version)
        );
        // Versions are JSON numbers a JavaScript client sends back: they fit in 53 bits.
        for t in [&t1, &t2, &t3, &PixelTable::empty()] {
            assert!(t.topo_version < 1 << VERSION_BITS);
            assert!(t.geom_version < 1 << VERSION_BITS);
            assert_eq!(t.topo_version as f64 as u64, t.topo_version);
            assert_eq!(t.geom_version as f64 as u64, t.geom_version);
        }
        // Seeds follow identity, not index.
        let pr = t3
            .emitter(&EmitterId::Prop(crate::test_util::pid(1)))
            .unwrap();
        assert_eq!(t3.pos[pr.first as usize][3], t1.pos[0][3]);
    }

    fn arb_stage() -> impl Strategy<Value = Stage> {
        let prop = (
            any::<bool>(),
            1u32..20,
            1u32..4,
            1u32..3,
            any::<bool>(),
            any::<bool>(),
            proptest::collection::vec((0u32..40, 0u32..6), 0..3),
        );
        (proptest::collection::vec(prop, 0..6), any::<u64>()).prop_map(|(props, shuffle)| {
            let props: Vec<Prop> = props
                .into_iter()
                .enumerate()
                .map(|(i, (is_m, a, b, sps, reverse, enabled, hidden))| {
                    let n = i as u128 + 1;
                    let mut p = if is_m {
                        matrix(n, &format!("p{n}"), b, a * sps, sps)
                    } else {
                        line(n, &format!("p{n}"), a * b, b, &[])
                    };
                    p.reverse = reverse;
                    p.enabled = enabled || i % 3 == 0;
                    p.hidden_nodes = NodeRangeSet(hidden.iter().map(|&(s, l)| s..s + l).collect());
                    p
                })
                .collect();
            let mut s = stage(props);
            // Deterministic shuffle of emitter_order; drop one entry to exercise the append rule.
            let mut order: Vec<EmitterId> = s.emitter_order.iter().copied().collect();
            let len = order.len();
            for i in (1..len).rev() {
                let j = (mix64(shuffle ^ i as u64) % (i as u64 + 1)) as usize;
                order.swap(i, j);
            }
            if shuffle % 2 == 0 {
                order.pop();
            }
            s.emitter_order = order.into_iter().collect();
            s
        })
    }

    proptest! {
        /// 03 §8.7 P1–P5 (P6 holds by construction: the table is immutable).
        #[test]
        fn pixel_table_invariants(s in arb_stage()) {
            let (t, _) = compile(&s);
            let order = effective_emitter_order(&s);
            // P1: emitters contiguous, in order, covering [0, N).
            prop_assert_eq!(t.emitter_ids.to_vec(), order);
            let mut next = 0;
            for r in &t.emitters {
                prop_assert_eq!(r.first, next);
                next = r.end();
            }
            prop_assert_eq!(next, t.len);
            prop_assert_eq!(t.padded_len % 64, 0);
            prop_assert!(t.padded_len >= t.len && t.padded_len < t.len + 64);
            for (e, r) in t.emitters.iter().enumerate() {
                // P2: strictly increasing wire index within an emitter.
                for i in r.first..r.end() {
                    let topo = t.topo[i as usize];
                    prop_assert_eq!(topo[0], e as u32);
                    if i > r.first {
                        prop_assert!(topo[1] > t.topo[i as usize - 1][1]);
                    }
                    prop_assert_eq!(t.wire[e].pixel_of(topo[1]), Some(i));
                    // Every pixel is in exactly the strand topo says, at the index it says.
                    let sr = t.strands[topo[2] as usize];
                    prop_assert_eq!(sr.emitter, e as u32);
                    let at = topo[3];
                    let p = match sr.stride {
                        0 => t.strand_list[(sr.list_offset + at) as usize],
                        1 => sr.first + at,
                        _ => sr.first - at,
                    };
                    prop_assert_eq!(p, i);
                }
                let strand_px: u32 = t.strands[r.strand_first as usize..(r.strand_first + r.strand_count) as usize]
                    .iter().map(|s| s.len).sum();
                prop_assert_eq!(strand_px, r.len);
            }
            // P3: identity injective and consistent with topo.
            let ids: HashSet<PixelIdentity> = t.identity.iter().copied().collect();
            prop_assert_eq!(ids.len(), t.len as usize);
            for (i, id) in t.identity.iter().enumerate() {
                prop_assert_eq!([id.emitter, id.wire], [t.topo[i][0], t.topo[i][1]]);
            }
            // P4: finite positions, zero padding, inside bounds.
            for i in 0..t.padded_len as usize {
                let p = t.pos[i];
                if i < t.len as usize {
                    prop_assert!(p.iter().all(|c| c.is_finite()));
                    prop_assert!(t.bounds.contains([p[0], p[1], p[2]]));
                } else {
                    prop_assert_eq!(p, [0.0; 4]);
                    prop_assert_eq!(t.topo[i], [0; 4]);
                }
            }
            // P5: equal topology version ⇒ equal identity (recompile is identical).
            let (t2, _) = compile(&s);
            prop_assert_eq!(t2.topo_version, t.topo_version);
            prop_assert_eq!(&t2.identity, &t.identity);
        }
    }
}
