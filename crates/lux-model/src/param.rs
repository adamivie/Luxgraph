//! The show's parameter table (01 §7.4): path ↔ 01 [`SlotId`], RT metadata, document values.
//!
//! Built by the Compiler (Control in M0) for every epoch with [`ParamTableBuilder`]; published
//! as `CompiledShow.params`. It is the source of every `SlotId`, including the per-param slot
//! ids in 02's `ParamLayout` (errata E6).

use std::collections::HashMap;

use lux_core::rt::{SlotId, SlotState};
use serde::{Deserialize, Serialize};

use crate::path::ParamPath;

/// 64-bit stable hash of a canonical parameter path (01 calls it `ParamKey`; renamed to avoid
/// clashing with 02's string `ParamKey`). FNV-1a over the UTF-8 text.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ParamPathHash(pub u64);

impl ParamPathHash {
    /// Hash of `path`.
    #[must_use]
    pub fn of(path: &ParamPath) -> Self {
        Self::of_str(path.as_str())
    }

    /// Hash of a path's text (no validation).
    #[must_use]
    pub const fn of_str(s: &str) -> Self {
        let bytes = s.as_bytes();
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut i = 0;
        while i < bytes.len() {
            h ^= bytes[i] as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
            i += 1;
        }
        Self(h)
    }
}

/// Value type of a live parameter (uniform `[f32; 4]` encoding, 01 §5.3).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ParamValueKind {
    /// Scalar in `v[0]`.
    F32,
    /// Integer in `v[0]` (as f32).
    I32,
    /// 0 / 1 in `v[0]`.
    Bool,
    /// Variant index in `v[0]`; `n` variants.
    Enum {
        /// Number of variants.
        n: u16,
    },
    /// Linear RGBW in `v[0..4]`.
    Color,
    /// 2-vector.
    Vec2,
    /// 3-vector.
    Vec3,
    /// 4-vector.
    Vec4,
    /// Momentary trigger (no stored value).
    Trigger,
}

/// RT-safe (Copy) metadata of one slot.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParamMetaRt {
    /// Value type.
    pub kind: ParamValueKind,
    /// Lower clamp bound (applied to every component).
    pub min: f32,
    /// Upper clamp bound.
    pub max: f32,
    /// Default dezipper time for live changes (0 = jump).
    pub smoothing_ms: f32,
}

impl ParamMetaRt {
    /// Scalar in `[min, max]` with the given smoothing.
    #[must_use]
    pub const fn scalar(min: f32, max: f32, smoothing_ms: f32) -> Self {
        Self {
            kind: ParamValueKind::F32,
            min,
            max,
            smoothing_ms,
        }
    }

    /// Boolean.
    #[must_use]
    pub const fn boolean() -> Self {
        Self {
            kind: ParamValueKind::Bool,
            min: 0.0,
            max: 1.0,
            smoothing_ms: 0.0,
        }
    }

    /// Enum with `n` variants.
    #[must_use]
    pub const fn enumeration(n: u16) -> Self {
        Self {
            kind: ParamValueKind::Enum { n },
            min: 0.0,
            max: if n == 0 { 0.0 } else { (n - 1) as f32 },
            smoothing_ms: 0.0,
        }
    }

    /// Clamps `v` to the range; enum/int/bool values are also rounded.
    #[must_use]
    pub fn clamp(&self, mut v: [f32; 4]) -> [f32; 4] {
        for x in &mut v {
            let y = if x.is_nan() {
                self.min
            } else {
                x.clamp(self.min, self.max)
            };
            *x = match self.kind {
                ParamValueKind::I32 | ParamValueKind::Bool | ParamValueKind::Enum { .. } => {
                    y.round()
                }
                _ => y,
            };
        }
        v
    }

    /// Converts a JSON value (CLI `--set`, document params) to the slot encoding.
    /// Numbers and bools fill `v[0]`; arrays of up to 4 numbers fill `v[0..n]`; colour objects
    /// `{r,g,b[,w]}` fill RGBW. Returns `None` for shapes that do not match `kind` (enum names
    /// need the descriptor's option list and are resolved by the owner of the param).
    #[must_use]
    pub fn encode_json(&self, value: &serde_json::Value) -> Option<[f32; 4]> {
        use serde_json::Value as J;
        let num = |v: &J| v.as_f64().map(|f| f as f32);
        let raw = match (self.kind, value) {
            (ParamValueKind::Trigger, _) => return None,
            (_, J::Bool(b)) => [f32::from(u8::from(*b)), 0.0, 0.0, 0.0],
            (_, J::Number(_)) => [num(value)?, 0.0, 0.0, 0.0],
            (
                ParamValueKind::Color
                | ParamValueKind::Vec2
                | ParamValueKind::Vec3
                | ParamValueKind::Vec4,
                J::Array(a),
            ) if a.len() <= 4 => {
                let mut out = [0.0; 4];
                for (o, x) in out.iter_mut().zip(a) {
                    *o = num(x)?;
                }
                out
            }
            (ParamValueKind::Color, J::Object(o)) => [
                num(o.get("r")?)?,
                num(o.get("g")?)?,
                num(o.get("b")?)?,
                o.get("w").map_or(Some(0.0), num)?,
            ],
            _ => return None,
        };
        Some(self.clamp(raw))
    }
}

/// Path ↔ slot table of one epoch.
#[derive(Clone, Debug, Default)]
pub struct ParamTable {
    by_path: HashMap<ParamPath, SlotId>,
    by_hash: HashMap<ParamPathHash, SlotId>,
    metas: Box<[ParamMetaRt]>,
    paths: Box<[ParamPath]>,
    doc_values: Box<[[f32; 4]]>,
}

impl ParamTable {
    /// Number of slots.
    #[must_use]
    pub fn len(&self) -> usize {
        self.metas.len()
    }

    /// True if empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.metas.is_empty()
    }

    /// Slot of a path (non-RT).
    #[must_use]
    pub fn slot(&self, path: &ParamPath) -> Option<SlotId> {
        self.by_path.get(path).copied()
    }

    /// Slot by path hash (used for `slot_carry` across epochs).
    #[must_use]
    pub fn slot_by_hash(&self, h: ParamPathHash) -> Option<SlotId> {
        self.by_hash.get(&h).copied()
    }

    /// RT metadata of a slot.
    #[must_use]
    pub fn meta(&self, slot: SlotId) -> Option<&ParamMetaRt> {
        self.metas.get(slot.index())
    }

    /// Path of a slot.
    #[must_use]
    pub fn path(&self, slot: SlotId) -> Option<&ParamPath> {
        self.paths.get(slot.index())
    }

    /// Document value of a slot at compile time.
    #[must_use]
    pub fn doc_value(&self, slot: SlotId) -> Option<[f32; 4]> {
        self.doc_values.get(slot.index()).copied()
    }

    /// All metadata, indexed by slot.
    #[must_use]
    pub fn metas(&self) -> &[ParamMetaRt] {
        &self.metas
    }

    /// Fresh slot states for this table (`ShowSwap.new_slots`), doc values filled in.
    #[must_use]
    pub fn initial_slots(&self) -> Box<[SlotState]> {
        self.doc_values
            .iter()
            .zip(self.metas.iter())
            .map(|(&v, m)| {
                let mut s = SlotState::with_doc(v);
                s.smoothing_ms = m.smoothing_ms;
                s
            })
            .collect()
    }

    /// `(old slot, new slot)` pairs for paths present in both tables (`ShowSwap.slot_carry`).
    #[must_use]
    pub fn carry_from(&self, old: &ParamTable) -> Box<[(u32, u32)]> {
        let mut v: Vec<(u32, u32)> = self
            .paths
            .iter()
            .enumerate()
            .filter_map(|(new, p)| {
                let o = old.slot_by_hash(ParamPathHash::of(p))?;
                Some((o.0, u32::try_from(new).ok()?))
            })
            .collect();
        v.sort_unstable();
        v.into_boxed_slice()
    }
}

/// Error building a [`ParamTable`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ParamTableError {
    /// The same path was registered twice.
    #[error("duplicate parameter path {0}")]
    Duplicate(ParamPath),
    /// Two different paths hash equally (astronomically unlikely; reported, not ignored).
    #[error("parameter path hash collision between {0} and {1}")]
    HashCollision(ParamPath, ParamPath),
    /// More than `u32::MAX` slots.
    #[error("too many parameter slots")]
    Overflow,
}

/// Incremental builder; slots are allocated densely in insertion order.
#[derive(Debug, Default)]
pub struct ParamTableBuilder {
    table: ParamTable,
    metas: Vec<ParamMetaRt>,
    paths: Vec<ParamPath>,
    docs: Vec<[f32; 4]>,
}

impl ParamTableBuilder {
    /// Empty builder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Allocates a slot for `path`.
    ///
    /// # Errors
    /// [`ParamTableError`] on duplicates, hash collisions or overflow.
    pub fn insert(
        &mut self,
        path: ParamPath,
        meta: ParamMetaRt,
        doc_value: [f32; 4],
    ) -> Result<SlotId, ParamTableError> {
        if self.table.by_path.contains_key(&path) {
            return Err(ParamTableError::Duplicate(path));
        }
        let h = ParamPathHash::of(&path);
        if let Some(&other) = self.table.by_hash.get(&h) {
            return Err(ParamTableError::HashCollision(
                self.paths[other.index()].clone(),
                path,
            ));
        }
        let id = SlotId(u32::try_from(self.metas.len()).map_err(|_| ParamTableError::Overflow)?);
        self.table.by_path.insert(path.clone(), id);
        self.table.by_hash.insert(h, id);
        self.metas.push(meta);
        self.paths.push(path);
        self.docs.push(meta.clamp(doc_value));
        Ok(id)
    }

    /// Number of slots allocated so far (the next insert gets `SlotId(len)`).
    #[must_use]
    pub fn len(&self) -> usize {
        self.metas.len()
    }

    /// True if no slot has been allocated.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.metas.is_empty()
    }

    /// Finishes the table.
    #[must_use]
    pub fn build(mut self) -> ParamTable {
        self.table.metas = self.metas.into_boxed_slice();
        self.table.paths = self.paths.into_boxed_slice();
        self.table.doc_values = self.docs.into_boxed_slice();
        self.table
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> ParamPath {
        ParamPath::new(s).unwrap()
    }

    #[test]
    fn build_lookup_carry() {
        let mut b = ParamTableBuilder::new();
        let a = b
            .insert(
                p("/master/intensity"),
                ParamMetaRt::scalar(0.0, 1.0, 20.0),
                [2.0; 4],
            )
            .unwrap();
        let m = b
            .insert(p("/x/mute"), ParamMetaRt::boolean(), [1.0, 0.0, 0.0, 0.0])
            .unwrap();
        assert!(matches!(
            b.insert(p("/x/mute"), ParamMetaRt::boolean(), [0.0; 4]),
            Err(ParamTableError::Duplicate(_))
        ));
        let t = b.build();
        assert_eq!(t.len(), 2);
        assert_eq!(t.slot(&p("/master/intensity")), Some(a));
        assert_eq!(t.doc_value(a), Some([1.0; 4]));
        let slots = t.initial_slots();
        assert_eq!(slots[m.index()].doc_value[0], 1.0);
        assert_eq!(slots[a.index()].smoothing_ms, 20.0);

        let mut b2 = ParamTableBuilder::new();
        b2.insert(p("/x/mute"), ParamMetaRt::boolean(), [0.0; 4])
            .unwrap();
        b2.insert(p("/new"), ParamMetaRt::boolean(), [0.0; 4])
            .unwrap();
        let t2 = b2.build();
        assert_eq!(&*t2.carry_from(&t), &[(1, 0)]);
    }

    #[test]
    fn json_encoding() {
        let s = ParamMetaRt::scalar(0.0, 1.0, 0.0);
        assert_eq!(
            s.encode_json(&serde_json::json!(0.5)),
            Some([0.5, 0.0, 0.0, 0.0])
        );
        assert_eq!(
            s.encode_json(&serde_json::json!(true)),
            Some([1.0, 0.0, 0.0, 0.0])
        );
        assert_eq!(s.encode_json(&serde_json::json!("x")), None);
        let c = ParamMetaRt {
            kind: ParamValueKind::Color,
            min: 0.0,
            max: 4.0,
            smoothing_ms: 0.0,
        };
        assert_eq!(
            c.encode_json(&serde_json::json!([1, 0.5, 0])),
            Some([1.0, 0.5, 0.0, 0.0])
        );
        assert_eq!(
            c.encode_json(&serde_json::json!({"r": 1, "g": 2, "b": 3, "w": 9})),
            Some([1.0, 2.0, 3.0, 4.0])
        );
        assert_eq!(
            ParamMetaRt::enumeration(5).encode_json(&serde_json::json!(2.6)),
            Some([3.0, 0.0, 0.0, 0.0])
        );
    }

    #[test]
    fn hash_is_stable() {
        // FNV-1a test vector.
        assert_eq!(ParamPathHash::of_str("a").0, 0xaf63_dc4c_8601_ec8c);
    }
}
