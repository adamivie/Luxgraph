//! World transforms through the assembly hierarchy (03 §4.2, §6.1).
//!
//! `world(prop) = assembly_chain(prop.parent) ∘ prop.transform`, composed root-first, in
//! double precision. A cycle, a chain deeper than [`MAX_ASSEMBLY_DEPTH`], a missing parent or
//! an invalid assembly transform is an error (`S0130` / `S0131` / `S0111`): the affected
//! assemblies and everything under them use the identity as their chain, and the compiler
//! reports the diagnostic (the props keep their own transforms, so nothing disappears).

use std::collections::{BTreeSet, HashMap};

use lux_core::id::{AssemblyId, IdMap};
use thiserror::Error;

use crate::doc::{Assembly, EmitterId, Stage, Transform3};

/// Maximum assembly nesting depth.
pub const MAX_ASSEMBLY_DEPTH: usize = 16;

/// An affine 3×4 matrix (rows, double precision), the compiled form of a [`Transform3`]
/// chain. `p' = M · (p, 1)`.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Affine3 {
    /// Row-major 3×4.
    pub m: [[f64; 4]; 3],
}

impl Default for Affine3 {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Affine3 {
    /// Identity.
    pub const IDENTITY: Self = Self {
        m: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
        ],
    };

    /// `self ∘ other` (apply `other` first).
    #[must_use]
    pub fn then_after(&self, other: &Self) -> Self {
        let a = &self.m;
        let b = &other.m;
        let mut m = [[0.0; 4]; 3];
        for (r, row) in m.iter_mut().enumerate() {
            for (c, v) in row.iter_mut().enumerate() {
                let mut s = a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c];
                if c == 3 {
                    s += a[r][3];
                }
                *v = s;
            }
        }
        Self { m }
    }

    /// Maps a point.
    #[must_use]
    pub fn apply(&self, p: [f64; 3]) -> [f64; 3] {
        let m = &self.m;
        [0, 1, 2].map(|r| m[r][0] * p[0] + m[r][1] * p[1] + m[r][2] * p[2] + m[r][3])
    }

    /// Maps a direction (no translation).
    #[must_use]
    pub fn apply_vector(&self, v: [f64; 3]) -> [f64; 3] {
        let m = &self.m;
        [0, 1, 2].map(|r| m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2])
    }

    /// Determinant of the linear part.
    #[must_use]
    pub fn det(&self) -> f64 {
        let m = &self.m;
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    }

    /// Inverse, if the linear part is invertible.
    #[must_use]
    pub fn inverse(&self) -> Option<Self> {
        let d = self.det();
        if !d.is_finite() || d.abs() < 1e-18 {
            return None;
        }
        let m = &self.m;
        let inv_d = 1.0 / d;
        let c = |r0: usize, c0: usize, r1: usize, c1: usize| {
            m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0]
        };
        let l = [
            [c(1, 1, 2, 2), -c(0, 1, 2, 2), c(0, 1, 1, 2)],
            [-c(1, 0, 2, 2), c(0, 0, 2, 2), -c(0, 0, 1, 2)],
            [c(1, 0, 2, 1), -c(0, 0, 2, 1), c(0, 0, 1, 1)],
        ]
        .map(|row| row.map(|v| v * inv_d));
        let t = [m[0][3], m[1][3], m[2][3]];
        let mut out = [[0.0; 4]; 3];
        for r in 0..3 {
            out[r][..3].copy_from_slice(&l[r]);
            out[r][3] = -(l[r][0] * t[0] + l[r][1] * t[1] + l[r][2] * t[2]);
        }
        Some(Self { m: out })
    }

    /// The matrix in `f32` (row-major 3×4) for GPU uploads and previews.
    #[must_use]
    pub fn to_f32(&self) -> [[f32; 4]; 3] {
        self.m.map(|r| r.map(|v| v as f32))
    }

    /// Decomposes into translation, rotation (unit quaternion `x, y, z, w`) and scale. Exact
    /// for matrices built from a [`Transform3`] chain without shear; a sheared matrix (a
    /// non-uniformly scaled parent with a rotated child) gets its closest rotation and the
    /// column lengths as scale. A negative determinant flips the sign of the x scale.
    #[must_use]
    pub fn decompose(&self) -> Option<Transform3> {
        let m = &self.m;
        let col = |c: usize| [m[0][c], m[1][c], m[2][c]];
        let norm = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        let mut s = [norm(col(0)), norm(col(1)), norm(col(2))];
        if s.iter().any(|v| !v.is_finite() || *v < 1e-12) {
            return None;
        }
        if self.det() < 0.0 {
            s[0] = -s[0];
        }
        let r = [0, 1, 2].map(|row| [0, 1, 2].map(|c| m[row][c] / s[c]));
        // Shepperd's method.
        let tr = r[0][0] + r[1][1] + r[2][2];
        let q = if tr > 0.0 {
            let k = (tr + 1.0).sqrt() * 2.0;
            [
                (r[2][1] - r[1][2]) / k,
                (r[0][2] - r[2][0]) / k,
                (r[1][0] - r[0][1]) / k,
                0.25 * k,
            ]
        } else if r[0][0] > r[1][1] && r[0][0] > r[2][2] {
            let k = (1.0 + r[0][0] - r[1][1] - r[2][2]).sqrt() * 2.0;
            [
                0.25 * k,
                (r[0][1] + r[1][0]) / k,
                (r[0][2] + r[2][0]) / k,
                (r[2][1] - r[1][2]) / k,
            ]
        } else if r[1][1] > r[2][2] {
            let k = (1.0 + r[1][1] - r[0][0] - r[2][2]).sqrt() * 2.0;
            [
                (r[0][1] + r[1][0]) / k,
                0.25 * k,
                (r[1][2] + r[2][1]) / k,
                (r[0][2] - r[2][0]) / k,
            ]
        } else {
            let k = (1.0 + r[2][2] - r[0][0] - r[1][1]).sqrt() * 2.0;
            [
                (r[0][2] + r[2][0]) / k,
                (r[1][2] + r[2][1]) / k,
                0.25 * k,
                (r[1][0] - r[0][1]) / k,
            ]
        };
        let qn = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
        if !qn.is_finite() || qn < 1e-12 {
            return None;
        }
        // Canonical sign: w ≥ 0.
        let sign = if q[3] < 0.0 { -1.0 } else { 1.0 };
        Some(Transform3 {
            translation: [m[0][3] as f32, m[1][3] as f32, m[2][3] as f32],
            rotation: q.map(|c| (sign * c / qn) as f32),
            scale: s.map(|v| v as f32),
        })
    }
}

/// Assembly hierarchy errors.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum AssemblyError {
    /// The parent chain loops.
    #[error("S0130: assembly cycle through {0}")]
    Cycle(AssemblyId),
    /// The chain is deeper than [`MAX_ASSEMBLY_DEPTH`].
    #[error("S0130: assembly chain deeper than 16 at {0}")]
    TooDeep(AssemblyId),
    /// A parent id does not exist.
    #[error("S0131: unknown assembly {0}")]
    Missing(AssemblyId),
    /// The assembly's transform is not finite or has a zero scale or rotation.
    #[error("S0111: assembly {0} has an invalid transform")]
    BadTransform(AssemblyId),
}

impl AssemblyError {
    /// Diagnostic code.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Cycle(_) | Self::TooDeep(_) => "S0130",
            Self::Missing(_) => "S0131",
            Self::BadTransform(_) => "S0111",
        }
    }

    /// The assembly the error is reported on.
    #[must_use]
    pub fn assembly(&self) -> AssemblyId {
        match self {
            Self::Cycle(a) | Self::TooDeep(a) | Self::Missing(a) | Self::BadTransform(a) => *a,
        }
    }
}

/// Composed world transform of every assembly (root-first), computed once per compile.
#[derive(Clone, Debug, Default)]
pub struct AssemblyWorld {
    /// World matrix per assembly.
    pub world: HashMap<AssemblyId, Affine3>,
    /// Assemblies whose chain is invalid (they and their descendants use identity).
    pub errors: Vec<AssemblyError>,
}

/// Validates a document transform (finite, |scale| ≥ 1e-6, non-zero quaternion).
#[must_use]
pub fn is_valid(t: &Transform3) -> bool {
    let finite = t
        .translation
        .iter()
        .chain(&t.rotation)
        .chain(&t.scale)
        .all(|c| c.is_finite());
    let q = t.rotation.map(f64::from);
    let qn = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    finite && t.scale.iter().all(|s| s.abs() >= 1e-6) && qn > 1e-9
}

/// Composes a single transform to a matrix (scale, then rotation, then translation). The
/// quaternion is normalised; a zero quaternion is treated as the identity rotation.
#[must_use]
pub fn to_affine(t: &Transform3) -> Affine3 {
    let q = t.rotation.map(f64::from);
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    let [x, y, z, w] = if n > 1e-9 && n.is_finite() {
        q.map(|c| c / n)
    } else {
        [0.0, 0.0, 0.0, 1.0]
    };
    let r = [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - z * w),
            2.0 * (x * z + y * w),
        ],
        [
            2.0 * (x * y + z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - x * w),
        ],
        [
            2.0 * (x * z - y * w),
            2.0 * (y * z + x * w),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ];
    let s = t.scale.map(f64::from);
    let tr = t.translation.map(f64::from);
    let mut m = [[0.0; 4]; 3];
    for row in 0..3 {
        for c in 0..3 {
            m[row][c] = r[row][c] * s[c];
        }
        m[row][3] = tr[row];
    }
    Affine3 { m }
}

/// Resolves all assembly chains of `stage`.
#[must_use]
pub fn resolve_assemblies(assemblies: &IdMap<AssemblyId, Assembly>) -> AssemblyWorld {
    #[derive(Copy, Clone)]
    enum State {
        Ok(Affine3, usize),
        Bad,
    }
    let mut state: HashMap<AssemblyId, State> = HashMap::with_capacity(assemblies.len());
    let mut errors: Vec<AssemblyError> = Vec::new();
    for &id in assemblies.keys() {
        if state.contains_key(&id) {
            continue;
        }
        // Walk up to the root, a resolved ancestor or a problem.
        let mut chain: Vec<AssemblyId> = Vec::new();
        let mut cur = id;
        let base = loop {
            if let Some(s) = state.get(&cur) {
                break *s;
            }
            let Some(a) = assemblies.get(&cur) else {
                errors.push(AssemblyError::Missing(cur));
                break State::Bad;
            };
            if chain.contains(&cur) {
                errors.push(AssemblyError::Cycle(cur));
                break State::Bad;
            }
            chain.push(cur);
            if !is_valid(&a.transform) {
                errors.push(AssemblyError::BadTransform(cur));
                break State::Bad;
            }
            match a.parent {
                None => break State::Ok(Affine3::IDENTITY, 0),
                Some(p) => cur = p,
            }
        };
        let mut acc = base;
        for a in chain.iter().rev() {
            acc = match acc {
                State::Bad => State::Bad,
                State::Ok(_, depth) if depth >= MAX_ASSEMBLY_DEPTH => {
                    errors.push(AssemblyError::TooDeep(*a));
                    State::Bad
                }
                State::Ok(m, depth) => {
                    let local = assemblies
                        .get(a)
                        .map_or(Affine3::IDENTITY, |x| to_affine(&x.transform));
                    State::Ok(m.then_after(&local), depth + 1)
                }
            };
            state.insert(*a, acc);
        }
    }
    let world = state
        .into_iter()
        .filter_map(|(id, s)| match s {
            State::Ok(m, _) => Some((id, m)),
            State::Bad => None,
        })
        .collect();
    errors.sort_by_key(AssemblyError::assembly);
    errors.dedup();
    AssemblyWorld { world, errors }
}

impl AssemblyWorld {
    /// World matrix of `parent` (identity for none, unknown or invalid chains).
    #[must_use]
    pub fn chain(&self, parent: Option<AssemblyId>) -> Affine3 {
        parent
            .and_then(|p| self.world.get(&p).copied())
            .unwrap_or(Affine3::IDENTITY)
    }
}

/// World transform of a prop or scenery object with `parent` and local `t`.
#[must_use]
pub fn world_of(world: &AssemblyWorld, parent: Option<AssemblyId>, t: &Transform3) -> Affine3 {
    world.chain(parent).then_after(&to_affine(t))
}

/// Every assembly at or below `assembly` (itself included).
#[must_use]
pub fn assemblies_under(stage: &Stage, assembly: AssemblyId) -> BTreeSet<AssemblyId> {
    let mut out = BTreeSet::new();
    out.insert(assembly);
    // Fixed point over the parent relation (bounded by the assembly count; cycles terminate).
    loop {
        let before = out.len();
        for (id, a) in &stage.assemblies {
            if a.parent.is_some_and(|p| out.contains(&p)) {
                out.insert(*id);
            }
        }
        if out.len() == before {
            return out;
        }
    }
}

/// Every prop whose world transform depends on `assembly` (for geometry-only dirt).
#[must_use]
pub fn props_under(stage: &Stage, assembly: AssemblyId) -> Vec<EmitterId> {
    let under = assemblies_under(stage, assembly);
    let mut out: Vec<EmitterId> = stage
        .props
        .iter()
        .filter(|(_, p)| p.parent.is_some_and(|a| under.contains(&a)))
        .map(|(id, _)| EmitterId::Prop(*id))
        .collect();
    out.sort_unstable();
    out
}

#[cfg(test)]
mod tests {
    use lux_core::id::Id;
    use proptest::prelude::*;

    use super::*;

    fn aid(n: u128) -> AssemblyId {
        Id::from_u128(500 + n)
    }

    fn asm(n: u128, parent: Option<u128>, t: Transform3) -> Assembly {
        Assembly {
            id: aid(n),
            name: format!("a{n}"),
            parent: parent.map(aid),
            transform: t,
            locked: false,
        }
    }

    fn shift(x: f32) -> Transform3 {
        Transform3 {
            translation: [x, 0.0, 0.0],
            ..Transform3::default()
        }
    }

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-9)
    }

    #[test]
    fn chains_compose_root_first() {
        let mut m = IdMap::default();
        m.insert(aid(1), asm(1, None, shift(1.0)));
        let quarter = Transform3 {
            rotation: [
                0.0,
                0.0,
                std::f32::consts::FRAC_1_SQRT_2,
                std::f32::consts::FRAC_1_SQRT_2,
            ],
            ..shift(10.0)
        };
        m.insert(aid(2), asm(2, Some(1), quarter));
        let w = resolve_assemblies(&m);
        assert!(w.errors.is_empty());
        // Child of a2: local (1, 0, 0) → rotated to (0, 1, 0) → +10 → +1.
        let p = world_of(&w, Some(aid(2)), &shift(1.0)).apply([0.0; 3]);
        assert!(close(p, [11.0, 1.0, 0.0]), "{p:?}");
    }

    #[test]
    fn cycles_depth_and_missing_parents_are_reported() {
        let mut m = IdMap::default();
        m.insert(aid(1), asm(1, Some(2), shift(1.0)));
        m.insert(aid(2), asm(2, Some(1), shift(1.0)));
        m.insert(aid(3), asm(3, Some(99), shift(1.0)));
        m.insert(aid(4), asm(4, Some(1), shift(1.0)));
        let w = resolve_assemblies(&m);
        assert!(
            w.errors
                .iter()
                .any(|e| matches!(e, AssemblyError::Cycle(_)))
        );
        assert!(w.errors.contains(&AssemblyError::Missing(aid(99))));
        assert!(w.world.is_empty(), "{:?}", w.world);
        assert_eq!(w.chain(Some(aid(4))), Affine3::IDENTITY);
        // 17 levels: too deep.
        let mut m = IdMap::default();
        for i in 0..17u128 {
            m.insert(aid(i), asm(i, i.checked_sub(1), shift(1.0)));
        }
        let w = resolve_assemblies(&m);
        assert!(
            w.errors
                .iter()
                .any(|e| matches!(e, AssemblyError::TooDeep(_)))
        );
        assert!(w.world.contains_key(&aid(15)));
        assert!(!w.world.contains_key(&aid(16)));
        let p = w.chain(Some(aid(15))).apply([0.0; 3]);
        assert!(close(p, [16.0, 0.0, 0.0]));
    }

    #[test]
    fn props_under_follows_nested_assemblies() {
        let mut s = Stage::default();
        s.assemblies.insert(aid(1), asm(1, None, shift(1.0)));
        s.assemblies.insert(aid(2), asm(2, Some(1), shift(1.0)));
        let mut p = crate::test_util::line(1, "a", 3, 1, &[]);
        p.parent = Some(aid(2));
        s.props.insert(p.id, p);
        s.props.insert(
            crate::test_util::pid(2),
            crate::test_util::line(2, "b", 3, 1, &[]),
        );
        assert_eq!(
            props_under(&s, aid(1)),
            [EmitterId::Prop(crate::test_util::pid(1))]
        );
        assert!(props_under(&s, aid(7)).is_empty());
    }

    fn arb_t() -> impl Strategy<Value = Transform3> {
        (
            proptest::array::uniform3(-10.0f32..10.0),
            proptest::array::uniform4(-1.0f32..1.0),
            proptest::array::uniform3(0.2f32..3.0),
        )
            .prop_filter("non-zero quaternion", |(_, q, _)| {
                q.iter().map(|c| c * c).sum::<f32>() > 0.01
            })
            .prop_map(|(translation, rotation, scale)| Transform3 {
                translation,
                rotation,
                scale,
            })
    }

    proptest! {
        /// `inverse` inverts and `decompose ∘ to_affine` is the identity for unsheared
        /// transforms (up to f32 storage precision).
        #[test]
        fn inverse_and_decompose(t in arb_t(), p in proptest::array::uniform3(-5.0f64..5.0)) {
            let a = to_affine(&t);
            let back = a.inverse().unwrap().apply(a.apply(p));
            prop_assert!(close_tol(back, p, 1e-9));
            let d = a.decompose().unwrap();
            let again = to_affine(&d);
            prop_assert!(close_tol(again.apply(p), a.apply(p), 1e-4), "{:?} vs {:?}", d, t);
        }
    }

    fn close_tol(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < tol * (1.0 + b[k].abs()))
    }
}
