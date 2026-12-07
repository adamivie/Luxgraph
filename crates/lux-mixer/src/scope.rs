//! Track scope resolution (05 §6.1) over a compiled stage: the selection becomes a per-pixel
//! weight in `[0, 1]`; with `feather_m > 0` the weight is `smoothstep(0, feather, d)` of the
//! distance `d` from the pixel to the nearest pixel outside the selection (the spatial
//! boundary distance of 03, computed here with a uniform grid in `O(N)` expected time).
//!
//! **Owner:** mixer agent.

use std::collections::HashMap;
use std::sync::Arc;

use lux_model::doc::mixer::TrackScope;
use lux_model::doc::stage::Stage;
use lux_stage::PixelTable;

use crate::compile::ScopeResolver;

/// [`ScopeResolver`] over a document stage and its compiled pixel table.
#[derive(Clone, Copy, Debug)]
pub struct StageScopes<'a> {
    /// Stage document (selection names, tags).
    pub stage: &'a Stage,
    /// Compiled pixel table (resolution and positions).
    pub table: &'a PixelTable,
}

impl ScopeResolver for StageScopes<'_> {
    fn mask(&self, scope: &TrackScope) -> Result<Arc<[f32]>, String> {
        let n = self.table.len as usize;
        let set = lux_stage::resolve(&scope.selection, self.stage, self.table);
        let mut inside = vec![false; n];
        for r in set.iter_ranges() {
            let end = (r.end() as usize).min(n);
            for x in &mut inside[(r.start as usize).min(end)..end] {
                *x = true;
            }
        }
        if scope.invert {
            for x in &mut inside {
                *x = !*x;
            }
        }
        let pos: Vec<[f32; 3]> = (0..n)
            .map(|i| {
                let p = self.table.pos[i];
                [p[0], p[1], p[2]]
            })
            .collect();
        Ok(feathered(&inside, &pos, scope.feather_m).into())
    }
}

/// `smoothstep(0, 1, x)`.
fn smoothstep(x: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Grid cell of `p` for cell size `h`.
fn cell(p: [f32; 3], h: f32) -> (i64, i64, i64) {
    let c = |x: f32| {
        let v = (x / h).floor();
        if v.is_finite() { v as i64 } else { 0 }
    };
    (c(p[0]), c(p[1]), c(p[2]))
}

/// Weights of a selection with spatial feather `feather` (metres): 0 outside; inside,
/// `smoothstep(0, feather, distance to the nearest outside pixel)` (1 without feather or when no
/// pixel is outside).
#[must_use]
pub fn feathered(inside: &[bool], pos: &[[f32; 3]], feather: f32) -> Vec<f32> {
    let hard = || inside.iter().map(|&i| f32::from(u8::from(i))).collect();
    if !(feather.is_finite() && feather > 0.0) || inside.len() != pos.len() {
        return hard();
    }
    // Outside pixels bucketed by cells of size `feather`: any outside pixel within `feather`
    // of a point lies in the 27 cells around it.
    let mut grid: HashMap<(i64, i64, i64), Vec<u32>> = HashMap::new();
    for (i, (&ins, p)) in inside.iter().zip(pos).enumerate() {
        if !ins && let Ok(i) = u32::try_from(i) {
            grid.entry(cell(*p, feather)).or_default().push(i);
        }
    }
    if grid.is_empty() {
        return hard();
    }
    inside
        .iter()
        .zip(pos)
        .map(|(&ins, p)| {
            if !ins {
                return 0.0;
            }
            let (cx, cy, cz) = cell(*p, feather);
            let mut best = f32::INFINITY;
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        let Some(list) = grid.get(&(cx + dx, cy + dy, cz + dz)) else {
                            continue;
                        };
                        for &j in list {
                            let q = pos[j as usize];
                            let d2 = (p[0] - q[0]).powi(2)
                                + (p[1] - q[1]).powi(2)
                                + (p[2] - q[2]).powi(2);
                            best = best.min(d2);
                        }
                    }
                }
            }
            if best.is_finite() {
                smoothstep(best.sqrt() / feather)
            } else {
                1.0
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hard_and_inverted_edges() {
        let inside = [true, false, true];
        let pos = [[0.0; 3]; 3];
        assert_eq!(feathered(&inside, &pos, 0.0), vec![1.0, 0.0, 1.0]);
        assert_eq!(feathered(&inside, &pos, f32::NAN), vec![1.0, 0.0, 1.0]);
    }

    #[test]
    fn feather_ramps_with_distance() {
        // A line of pixels 0.1 m apart; the first 3 are outside.
        let n = 20;
        let pos: Vec<[f32; 3]> = (0..n).map(|i| [i as f32 * 0.1, 0.0, 0.0]).collect();
        let inside: Vec<bool> = (0..n).map(|i| i >= 3).collect();
        let w = feathered(&inside, &pos, 0.5);
        assert_eq!(&w[..3], &[0.0; 3]);
        // Distance 0.1 → smoothstep(0.2) = 0.104; ≥ 0.5 → 1.
        assert!((w[3] - smoothstep(0.2)).abs() < 1e-5, "{w:?}");
        for i in 3..n - 1 {
            assert!(w[i] <= w[i + 1] + 1e-6, "monotone: {w:?}");
        }
        assert!(w[8..].iter().all(|x| (*x - 1.0).abs() < 1e-6), "{w:?}");
        // Brute force agrees.
        for i in 3..n {
            let d = (0..3)
                .map(|j| (pos[i][0] - pos[j][0]).abs())
                .fold(f32::INFINITY, f32::min);
            assert!((w[i] - smoothstep(d / 0.5)).abs() < 1e-5);
        }
    }

    #[test]
    fn nothing_outside_is_full_weight() {
        let w = feathered(&[true, true], &[[0.0; 3], [1.0, 0.0, 0.0]], 0.3);
        assert_eq!(w, vec![1.0, 1.0]);
    }
}
