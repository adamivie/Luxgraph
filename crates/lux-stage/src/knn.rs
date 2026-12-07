//! Stage k-nearest-neighbour table and grid maps (03 §8.6). Built on the Compiler thread after
//! the pixel table; consumed by neighbourhood effects (blur, ripple, life) on CPU and GPU, by
//! the canvas footprint estimator and by `CellSize::Auto` buffer styles.
//!
//! Distances are stored as `f32` (the spec allows f16; deviation recorded in
//! `docs/dev/M1e-interfaces.md` §12: exact CPU/GPU agreement, ≤ 24 B per pixel extra).
//!
//! Both structures are deterministic: neighbours are ordered by `(distance, pixel index)`, and
//! the grid lists pixels of a cell in ascending index order. A geometry-only edit rebuilds
//! them (positions changed) but never changes their shapes' meaning; they carry no topology.

use std::collections::HashMap;

use crate::pixel_table::PixelTable;

/// Marker of a missing neighbour (fewer than `k` other pixels).
pub const NO_NEIGHBOUR: u32 = u32::MAX;
/// Largest supported `k` (`StageSettings.knn_k` is 1..=16).
pub const MAX_K: u8 = 16;

/// `k` nearest neighbours of every pixel, [`NO_NEIGHBOUR`] padded.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KnnTable {
    /// Neighbours per pixel (`StageSettings.knn_k`).
    pub k: u8,
    /// `len × k` neighbour indices ([`NO_NEIGHBOUR`] = none).
    pub idx: Box<[u32]>,
    /// `len × k` distances in metres, ascending per row (`f32::INFINITY` for none).
    pub dist: Box<[f32]>,
}

impl KnnTable {
    /// Neighbour indices of pixel `i` (padded with [`NO_NEIGHBOUR`]).
    #[must_use]
    pub fn neighbours(&self, i: u32) -> &[u32] {
        let k = usize::from(self.k);
        self.idx
            .get(i as usize * k..(i as usize + 1) * k)
            .unwrap_or(&[])
    }

    /// Distances of pixel `i`'s neighbours.
    #[must_use]
    pub fn distances(&self, i: u32) -> &[f32] {
        let k = usize::from(self.k);
        self.dist
            .get(i as usize * k..(i as usize + 1) * k)
            .unwrap_or(&[])
    }

    /// Median nearest-neighbour distance (0 without pairs).
    #[must_use]
    pub fn median_nn(&self) -> f32 {
        if self.k == 0 {
            return 0.0;
        }
        let mut d: Vec<f32> = self
            .dist
            .chunks(usize::from(self.k))
            .filter_map(|row| row.first().copied())
            .filter(|d| d.is_finite())
            .collect();
        if d.is_empty() {
            return 0.0;
        }
        d.sort_by(f32::total_cmp);
        d[d.len() / 2]
    }
}

/// Uniform grid over the stage bounds, for radius queries (CPU) and splat effects.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridMaps {
    /// Cell size in metres.
    pub cell_m: f32,
    /// Minimum corner of the grid (the table bounds' minimum).
    pub origin: [f32; 3],
    /// Grid dimensions.
    pub dims: [u32; 3],
    /// Prefix offsets into `pixels` per cell (`dims` product + 1).
    pub cell_start: Box<[u32]>,
    /// Pixel indices sorted by cell, ascending within a cell.
    pub pixels: Box<[u32]>,
}

impl GridMaps {
    fn cell_of(&self, p: [f32; 3]) -> [u32; 3] {
        [0, 1, 2].map(|k| {
            let c = ((p[k] - self.origin[k]) / self.cell_m).floor();
            if c.is_nan() || c < 0.0 {
                0
            } else {
                (c as u32).min(self.dims[k].saturating_sub(1))
            }
        })
    }

    fn cell_index(&self, c: [u32; 3]) -> usize {
        (c[2] as usize * self.dims[1] as usize + c[1] as usize) * self.dims[0] as usize
            + c[0] as usize
    }

    /// Pixels within `radius` metres of `p` (ascending pixel index). Allocates (Compiler,
    /// Control and Worker threads only).
    #[must_use]
    pub fn within(&self, table: &PixelTable, p: [f32; 3], radius: f32) -> Vec<u32> {
        let mut out = Vec::new();
        if self.pixels.is_empty() || radius.is_nan() || radius < 0.0 || self.cell_m <= 0.0 {
            return out;
        }
        let lo = self.cell_of([p[0] - radius, p[1] - radius, p[2] - radius]);
        let hi = self.cell_of([p[0] + radius, p[1] + radius, p[2] + radius]);
        let r2 = f64::from(radius) * f64::from(radius);
        for z in lo[2]..=hi[2] {
            for y in lo[1]..=hi[1] {
                for x in lo[0]..=hi[0] {
                    let c = self.cell_index([x, y, z]);
                    let (a, b) = (self.cell_start[c] as usize, self.cell_start[c + 1] as usize);
                    for &i in &self.pixels[a..b] {
                        if let Some(q) = table.position(i)
                            && dist2(p, q) <= r2
                        {
                            out.push(i);
                        }
                    }
                }
            }
        }
        out.sort_unstable();
        out
    }
}

fn dist2(a: [f32; 3], b: [f32; 3]) -> f64 {
    let d = [0, 1, 2].map(|k| f64::from(a[k]) - f64::from(b[k]));
    d[0] * d[0] + d[1] * d[1] + d[2] * d[2]
}

fn positions(table: &PixelTable) -> Vec<[f32; 3]> {
    table.pos[..table.len as usize]
        .iter()
        .map(|p| [p[0], p[1], p[2]])
        .collect()
}

/// Cell size of a hash grid with about one pixel per cell, over the dimensions that have
/// extent (a line of pixels is binned in 1D, a planar prop in 2D).
fn auto_cell(pos: &[[f32; 3]]) -> f64 {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for p in pos {
        for k in 0..3 {
            lo[k] = lo[k].min(f64::from(p[k]));
            hi[k] = hi[k].max(f64::from(p[k]));
        }
    }
    let ext: Vec<f64> = (0..3)
        .map(|k| hi[k] - lo[k])
        .filter(|e| *e > 1e-9)
        .collect();
    if ext.is_empty() {
        return 1.0;
    }
    let vol: f64 = ext.iter().product();
    let dims = ext.len() as f64;
    (vol / pos.len().max(1) as f64).powf(1.0 / dims).max(1e-6)
}

/// Builds the kNN table (deterministic tie-break by pixel index). `k` is clamped to
/// [`MAX_K`]; `k = 0` gives an empty table.
#[must_use]
pub fn build_knn(table: &PixelTable, k: u8) -> KnnTable {
    let k = k.min(MAX_K);
    let pos = positions(table);
    let n = pos.len();
    let ku = usize::from(k);
    let mut idx = vec![NO_NEIGHBOUR; n * ku];
    let mut dist = vec![f32::INFINITY; n * ku];
    if n <= 1 || k == 0 {
        return KnnTable {
            k,
            idx: idx.into(),
            dist: dist.into(),
        };
    }
    let cell = auto_cell(&pos);
    let key = |p: [f32; 3]| -> [i64; 3] { p.map(|c| (f64::from(c) / cell).floor() as i64) };
    let mut grid: HashMap<[i64; 3], Vec<u32>> = HashMap::with_capacity(n);
    for (i, p) in pos.iter().enumerate() {
        grid.entry(key(*p)).or_default().push(i as u32);
    }
    let (mut kmin, mut kmax) = ([i64::MAX; 3], [i64::MIN; 3]);
    for c in grid.keys() {
        for a in 0..3 {
            kmin[a] = kmin[a].min(c[a]);
            kmax[a] = kmax[a].max(c[a]);
        }
    }
    let max_r = (0..3).map(|a| kmax[a] - kmin[a]).max().unwrap_or(0) + 1;
    let want = ku.min(n - 1);
    let mut best: Vec<(f64, u32)> = Vec::with_capacity(want + 1);
    for (i, &p) in pos.iter().enumerate() {
        best.clear();
        let c = key(p);
        for r in 0..=max_r {
            // Every pixel in shell r is at least (r − 1)·cell away.
            if best.len() == want
                && best
                    .last()
                    .is_some_and(|b| b.0.sqrt() <= ((r - 1).max(0) as f64) * cell)
            {
                break;
            }
            for dz in -r..=r {
                for dy in -r..=r {
                    for dx in -r..=r {
                        if dx.abs().max(dy.abs()).max(dz.abs()) != r {
                            continue;
                        }
                        let Some(bucket) = grid.get(&[c[0] + dx, c[1] + dy, c[2] + dz]) else {
                            continue;
                        };
                        for &j in bucket {
                            if j as usize == i {
                                continue;
                            }
                            let cand = (dist2(p, pos[j as usize]), j);
                            if best.len() == want && best.last().is_some_and(|b| (b.0, b.1) <= cand)
                            {
                                continue;
                            }
                            let at = best.partition_point(|b| (b.0, b.1) < cand);
                            best.insert(at, cand);
                            best.truncate(want);
                        }
                    }
                }
            }
        }
        for (s, (d2, j)) in best.iter().enumerate() {
            idx[i * ku + s] = *j;
            dist[i * ku + s] = d2.sqrt() as f32;
        }
    }
    KnnTable {
        k,
        idx: idx.into(),
        dist: dist.into(),
    }
}

/// Builds the grid maps with cell size ≈ median nearest-neighbour distance (enlarged so the
/// grid has at most `4 · len + 1` cells).
#[must_use]
pub fn build_grid(table: &PixelTable, knn: &KnnTable) -> GridMaps {
    let pos = positions(table);
    if pos.is_empty() {
        return GridMaps::default();
    }
    let b = table.bounds;
    let ext = [0, 1, 2].map(|k| f64::from(b.max[k] - b.min[k]).max(0.0));
    let mut cell = f64::from(knn.median_nn());
    if cell.is_nan() || cell <= 0.0 {
        cell = auto_cell(&pos);
    }
    let cap = 4 * pos.len() as u64 + 1;
    let dims_for =
        |cell: f64| ext.map(|e| ((e / cell).floor() as u64 + 1).min(u64::from(u32::MAX)));
    let mut dims = dims_for(cell);
    while dims.iter().product::<u64>() > cap {
        cell *= 1.5;
        dims = dims_for(cell);
    }
    let dims = dims.map(|d| d as u32);
    let mut g = GridMaps {
        cell_m: cell as f32,
        origin: b.min,
        dims,
        cell_start: Box::new([]),
        pixels: Box::new([]),
    };
    let cells = dims.iter().map(|d| *d as usize).product::<usize>();
    let mut count = vec![0u32; cells + 1];
    let of: Vec<usize> = pos.iter().map(|p| g.cell_index(g.cell_of(*p))).collect();
    for &c in &of {
        count[c + 1] += 1;
    }
    for c in 0..cells {
        count[c + 1] += count[c];
    }
    let mut fill = count.clone();
    let mut pixels = vec![0u32; pos.len()];
    for (i, &c) in of.iter().enumerate() {
        pixels[fill[c] as usize] = i as u32;
        fill[c] += 1;
    }
    g.cell_start = count.into();
    g.pixels = pixels.into();
    g
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::compile::StageCompiler;
    use crate::doc::{PointCloudParams, PointData, PropModel};
    use crate::test_util::{line, stage};

    fn cloud(points: Vec<[f32; 3]>) -> PixelTable {
        let mut p = line(1, "c", 1, 1, &[]);
        p.transform = Default::default();
        p.model = PropModel::PointCloud(PointCloudParams {
            points: PointData::Inline(points.into_iter().map(Some).collect()),
            ..PointCloudParams::default()
        });
        StageCompiler::new()
            .compile(&stage(vec![p]))
            .table()
            .clone()
    }

    #[test]
    fn line_neighbours_and_ties() {
        let t = cloud((0..5).map(|i| [i as f32, 0.0, 0.0]).collect());
        let knn = build_knn(&t, 2);
        assert_eq!(knn.neighbours(0), [1, 2]);
        // Pixel 2: 1 and 3 tie at distance 1 → lower index first.
        assert_eq!(knn.neighbours(2), [1, 3]);
        assert_eq!(knn.distances(2), [1.0, 1.0]);
        assert_eq!(knn.median_nn(), 1.0);
        // More neighbours than pixels: padded.
        let knn = build_knn(&cloud(vec![[0.0; 3], [3.0, 4.0, 0.0]]), 3);
        assert_eq!(knn.neighbours(0), [1, NO_NEIGHBOUR, NO_NEIGHBOUR]);
        assert_eq!(knn.distances(0)[0], 5.0);
    }

    #[test]
    fn grid_radius_queries() {
        let t = cloud(
            (0..10)
                .map(|i| [i as f32 * 0.5, (i % 3) as f32, 0.0])
                .collect(),
        );
        let g = build_grid(&t, &build_knn(&t, 3));
        assert_eq!(*g.cell_start.last().unwrap() as usize, 10);
        let got = g.within(&t, [1.0, 1.0, 0.0], 1.0);
        let want: Vec<u32> = (0..10)
            .filter(|&i| dist2([1.0, 1.0, 0.0], t.position(i).unwrap()) <= 1.0)
            .collect();
        assert_eq!(got, want);
    }

    proptest! {
        /// kNN equals a brute-force sort by (distance, index); radius queries equal a scan.
        #[test]
        fn knn_matches_brute_force(
            pts in proptest::collection::vec(proptest::array::uniform3(-3i8..3), 2..60),
            k in 1u8..8,
            q in proptest::array::uniform3(-3.0f32..3.0),
            r in 0.0f32..3.0,
        ) {
            let pts: Vec<[f32; 3]> = pts.iter().map(|p| p.map(|c| f32::from(c) * 0.5)).collect();
            let t = cloud(pts);
            let knn = build_knn(&t, k);
            for i in 0..t.len {
                let p = t.position(i).unwrap();
                let mut all: Vec<(f64, u32)> = (0..t.len)
                    .filter(|&j| j != i)
                    .map(|j| (dist2(p, t.position(j).unwrap()), j))
                    .collect();
                all.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                let want: Vec<u32> = all.iter().take(usize::from(k)).map(|x| x.1).collect();
                let got: Vec<u32> = knn.neighbours(i).iter().copied().filter(|j| *j != NO_NEIGHBOUR).collect();
                prop_assert_eq!(got, want, "pixel {}", i);
            }
            let g = build_grid(&t, &knn);
            let want: Vec<u32> = (0..t.len)
                .filter(|&j| dist2(q, t.position(j).unwrap()) <= f64::from(r) * f64::from(r))
                .collect();
            prop_assert_eq!(g.within(&t, q, r), want);
        }
    }
}
