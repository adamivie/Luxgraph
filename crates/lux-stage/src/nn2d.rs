//! Planar nearest-neighbour distances on a uniform grid, used by buffer rasterisation
//! (`CellSize::Auto`, 03 §9.3) and canvas compilation (auto resolution and kNN footprints,
//! 03 §10.2, §10.4). Deterministic and `O(n · k)` expected.

use std::collections::HashMap;

/// Distances from every point to its `k` nearest *distinct-position* neighbours (ascending;
/// fewer when there are fewer points). With `wrap_u`, the first coordinate is periodic with
/// period 1 (`du = min(|Δu|, 1 − |Δu|)`, 03 §10.3). Non-finite points get no neighbours and are
/// never neighbours.
pub(crate) fn knn_distances(points: &[[f32; 2]], k: usize, wrap_u: bool) -> Vec<Vec<f32>> {
    let n = points.len();
    let mut out = vec![Vec::new(); n];
    if k == 0 || n < 2 {
        return out;
    }
    let finite: Vec<usize> = (0..n)
        .filter(|&i| points[i].iter().all(|c| c.is_finite()))
        .collect();
    if finite.len() < 2 {
        return out;
    }
    let mut lo = [f64::INFINITY; 2];
    let mut hi = [f64::NEG_INFINITY; 2];
    for &i in &finite {
        for a in 0..2 {
            let c = f64::from(points[i][a]);
            lo[a] = lo[a].min(c);
            hi[a] = hi[a].max(c);
        }
    }
    if wrap_u {
        // The periodic axis is tiled exactly: `dims[0] · cells[0] = 1`, so column distance
        // across the seam bounds the wrapped distance like everywhere else.
        lo[0] = 0.0;
        hi[0] = 1.0;
    }
    let ext = [hi[0] - lo[0], hi[1] - lo[1]];
    let span = ext[0].max(ext[1]).max(1e-12);
    #[allow(clippy::cast_precision_loss)]
    let m = finite.len() as f64;
    let live: Vec<f64> = ext.iter().copied().filter(|e| *e > span * 1e-9).collect();
    let cell = match live.len() {
        2 => (live[0] * live[1] / m).sqrt(),
        _ => span / m,
    }
    .max(span * 1e-6);
    #[allow(clippy::cast_possible_truncation)]
    let mut dims = ext.map(|e| ((e / cell).floor() as i64 + 1).clamp(1, 1 << 16));
    let mut cells = [cell; 2];
    if wrap_u {
        #[allow(clippy::cast_possible_truncation)]
        let d = ((1.0 / cell).floor() as i64).clamp(1, 1 << 16);
        dims[0] = d;
        #[allow(clippy::cast_precision_loss)]
        let c = 1.0 / d as f64;
        cells[0] = c;
    }
    let ring_cell = cells[0].min(cells[1]);
    #[allow(clippy::cast_possible_truncation)]
    let key = |p: [f32; 2]| -> [i64; 2] {
        [0, 1]
            .map(|a| (((f64::from(p[a]) - lo[a]) / cells[a]).floor() as i64).clamp(0, dims[a] - 1))
    };
    let mut grid: HashMap<[i64; 2], Vec<usize>> = HashMap::new();
    for &i in &finite {
        grid.entry(key(points[i])).or_default().push(i);
    }
    let dist = |a: [f32; 2], b: [f32; 2]| -> f64 {
        let mut du = (f64::from(a[0]) - f64::from(b[0])).abs();
        if wrap_u {
            du = du.min((1.0 - du).abs());
        }
        let dv = f64::from(a[1]) - f64::from(b[1]);
        du.hypot(dv)
    };
    let max_r = dims[0].max(dims[1]);
    let mut best: Vec<(f64, usize)> = Vec::with_capacity(k + 1);
    for &i in &finite {
        let p = points[i];
        let c = key(p);
        best.clear();
        for r in 0..=max_r {
            #[allow(clippy::cast_precision_loss)]
            let ring_min = ((r - 1).max(0) as f64) * ring_cell;
            if best.len() == k && best.last().is_some_and(|b| b.0 < ring_min) {
                break;
            }
            for dy in -r..=r {
                for dx in -r..=r {
                    if dx.abs().max(dy.abs()) != r {
                        continue;
                    }
                    let mut x = c[0] + dx;
                    if wrap_u {
                        x = x.rem_euclid(dims[0]);
                    }
                    let Some(bucket) = grid.get(&[x, c[1] + dy]) else {
                        continue;
                    };
                    for &j in bucket {
                        let d = dist(p, points[j]);
                        // A wrapped ring can revisit a cell: skip points already kept.
                        if j == i || d <= 0.0 || best.iter().any(|b| b.1 == j) {
                            continue;
                        }
                        let at = best.partition_point(|b| b.0 <= d);
                        if at < k {
                            best.insert(at, (d, j));
                            best.truncate(k);
                        }
                    }
                }
            }
        }
        #[allow(clippy::cast_possible_truncation)]
        {
            out[i] = best.iter().map(|b| b.0 as f32).collect();
        }
    }
    out
}

/// Median nearest-neighbour distance over at most `sample` evenly strided points (`None` when
/// no point has a distinct neighbour).
pub(crate) fn median_nn(points: &[[f32; 2]], wrap_u: bool, sample: usize) -> Option<f32> {
    let d = knn_distances(points, 1, wrap_u);
    let stride = points.len().div_ceil(sample.max(1)).max(1);
    let mut v: Vec<f32> = d
        .iter()
        .step_by(stride)
        .filter_map(|x| x.first().copied())
        .collect();
    if v.is_empty() {
        return None;
    }
    v.sort_by(f32::total_cmp);
    Some(v[v.len() / 2])
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use proptest::prelude::*;

    use super::*;

    fn brute(points: &[[f32; 2]], k: usize, wrap: bool) -> Vec<Vec<f32>> {
        points
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let mut d: Vec<f32> = points
                    .iter()
                    .enumerate()
                    .filter(|(j, _)| *j != i)
                    .map(|(_, q)| {
                        let mut du = (f64::from(p[0]) - f64::from(q[0])).abs();
                        if wrap {
                            du = du.min((1.0 - du).abs());
                        }
                        #[allow(clippy::cast_possible_truncation)]
                        let r = du.hypot(f64::from(p[1]) - f64::from(q[1])) as f32;
                        r
                    })
                    .filter(|d| *d > 0.0)
                    .collect();
                d.sort_by(f32::total_cmp);
                d.truncate(k);
                d
            })
            .collect()
    }

    #[test]
    fn line_and_duplicates() {
        let p = [[0.0, 0.0], [1.0, 0.0], [1.0, 0.0], [3.0, 0.0]];
        let d = knn_distances(&p, 2, false);
        assert_eq!(d[0], vec![1.0, 1.0]);
        assert_eq!(d[1], vec![1.0, 2.0]);
        assert_eq!(median_nn(&p, false, 16), Some(1.0));
        let w = knn_distances(&[[0.05, 0.0], [0.95, 0.0]], 1, true);
        assert!((w[0][0] - 0.1).abs() < 1e-6);
    }

    proptest! {
        #[test]
        fn agrees_with_brute_force(
            pts in prop::collection::vec((0u8..20, 0u8..20), 0..40),
            k in 1usize..5,
            wrap in any::<bool>(),
        ) {
            let p: Vec<[f32; 2]> = pts
                .iter()
                .map(|&(x, y)| [f32::from(x) / 20.0, f32::from(y) / 7.0])
                .collect();
            prop_assert_eq!(knn_distances(&p, k, wrap), brute(&p, k, wrap));
        }
    }
}
