//! Live-parameter slots (01 §5.3, errata E6).
//!
//! `RtState.slots` is the single live-parameter store of the engine. The Compiler allocates
//! one [`SlotId`] per parameter path in the `ParamTable` (lux-model) and builds a fresh
//! [`SlotTable`] for every epoch; Render is its only writer.

use serde::{Deserialize, Serialize};

use super::event::SourceTag;

/// Index of a live parameter in the current epoch's [`SlotTable`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SlotId(pub u32);

impl SlotId {
    /// As a table index.
    #[inline]
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Per-slot live state. Values are stored as `[f32; 4]` whatever the param type
/// (bool → 0/1, enum → index, colour → RGBW), so storage is uniform and `Copy`.
///
/// Base resolution (01 §5.3):
/// `base = live if live_active else arr if arr_active else env if env_abs_active else doc`
/// → `smoothed = dezip(base)` → `resolved = clamp(smoothed + mod_offset)`.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct SlotState {
    /// Base value from the Document (written by `ControlEvent::SetDocValue` / at compile).
    pub doc_value: [f32; 4],
    /// Performer value, valid while `live_active`.
    pub live_value: [f32; 4],
    /// A live override is active.
    pub live_active: bool,
    /// Source of the current live value.
    pub live_source: SourceTag,
    /// Arrangement automation value (06).
    pub arr_value: [f32; 4],
    /// An arrangement lane drives this slot now.
    pub arr_active: bool,
    /// Live override while `arr_active` (Back-to-Arrangement indicator).
    pub arr_overridden: bool,
    /// Absolute clip-envelope value (06).
    pub env_value: [f32; 4],
    /// The envelope value is active.
    pub env_abs_active: bool,
    /// Dezipper time constant in milliseconds for the current target (0 = jump).
    /// Set from `SetSlot.smoothing_ms`; additive to the 01 §5.3 field list.
    pub smoothing_ms: f32,
    /// After dezipper.
    pub smoothed: [f32; 4],
    /// `smoothed` + modulation offset, clamped (written at tick step 3).
    pub resolved: [f32; 4],
    /// Frame index of the last change to any input field.
    pub last_change_frame: u64,
}

const _: () = assert!(
    size_of::<SlotState>() <= 128,
    "SlotState budget is 128 B (01 §5.3)"
);

impl SlotState {
    /// New slot whose doc, smoothed and resolved values are `doc`.
    #[must_use]
    pub const fn with_doc(doc: [f32; 4]) -> Self {
        Self {
            doc_value: doc,
            live_value: [0.0; 4],
            live_active: false,
            live_source: SourceTag::Ui,
            arr_value: [0.0; 4],
            arr_active: false,
            arr_overridden: false,
            env_value: [0.0; 4],
            env_abs_active: false,
            smoothing_ms: 0.0,
            smoothed: doc,
            resolved: doc,
            last_change_frame: 0,
        }
    }

    /// The base value per the precedence rule.
    #[inline]
    #[must_use]
    pub fn base(&self) -> [f32; 4] {
        if self.live_active {
            self.live_value
        } else if self.arr_active {
            self.arr_value
        } else if self.env_abs_active {
            self.env_value
        } else {
            self.doc_value
        }
    }

    /// Advances `smoothed` toward [`base`](Self::base) by one frame of `dt_secs` using a
    /// one-pole low-pass with time constant `smoothing_ms` (jumps when 0).
    #[inline]
    pub fn step_smoothing(&mut self, dt_secs: f32) {
        let target = self.base();
        let k = Smoothing::from_ms(self.smoothing_ms, dt_secs).coeff;
        for (s, t) in self.smoothed.iter_mut().zip(target) {
            *s += (t - *s) * k;
        }
    }
}

impl Default for SlotState {
    fn default() -> Self {
        Self::with_doc([0.0; 4])
    }
}

/// One-pole smoothing coefficient: `y += (x - y) * coeff` per frame.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Smoothing {
    /// Per-frame coefficient in `(0, 1]`.
    pub coeff: f32,
}

impl Smoothing {
    /// Coefficient for time constant `ms` at frame interval `dt_secs`
    /// (`1 - exp(-dt/tau)`; `1.0` when `ms <= 0`).
    #[inline]
    #[must_use]
    pub fn from_ms(ms: f32, dt_secs: f32) -> Self {
        if ms <= 0.0 || dt_secs <= 0.0 || !ms.is_finite() {
            return Self { coeff: 1.0 };
        }
        let tau = ms * 1.0e-3;
        Self {
            coeff: (1.0 - (-dt_secs / tau).exp()).clamp(f32::MIN_POSITIVE, 1.0),
        }
    }
}

/// The epoch's slot storage (`RtState.slots`), preallocated by the Compiler.
#[derive(Clone, Debug, Default)]
pub struct SlotTable {
    slots: Box<[SlotState]>,
}

impl SlotTable {
    /// Table from preallocated states.
    #[must_use]
    pub fn new(slots: Box<[SlotState]>) -> Self {
        Self { slots }
    }

    /// Number of slots.
    #[must_use]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// True if there are no slots.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Slot by id (`None` if out of range, e.g. a stale id).
    #[inline]
    #[must_use]
    pub fn get(&self, id: SlotId) -> Option<&SlotState> {
        self.slots.get(id.index())
    }

    /// Mutable slot by id.
    #[inline]
    pub fn get_mut(&mut self, id: SlotId) -> Option<&mut SlotState> {
        self.slots.get_mut(id.index())
    }

    /// All slots.
    #[must_use]
    pub fn as_slice(&self) -> &[SlotState] {
        &self.slots
    }

    /// All slots, mutable.
    pub fn as_mut_slice(&mut self) -> &mut [SlotState] {
        &mut self.slots
    }

    /// Consumes the table, returning its storage (to retire it off the RT thread).
    #[must_use]
    pub fn into_inner(self) -> Box<[SlotState]> {
        self.slots
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence() {
        let mut s = SlotState::with_doc([1.0; 4]);
        assert_eq!(s.base(), [1.0; 4]);
        s.env_value = [2.0; 4];
        s.env_abs_active = true;
        assert_eq!(s.base(), [2.0; 4]);
        s.arr_value = [3.0; 4];
        s.arr_active = true;
        assert_eq!(s.base(), [3.0; 4]);
        s.live_value = [4.0; 4];
        s.live_active = true;
        assert_eq!(s.base(), [4.0; 4]);
    }

    #[test]
    fn smoothing_converges_and_jumps() {
        let mut s = SlotState::with_doc([0.0; 4]);
        s.doc_value = [1.0; 4];
        s.step_smoothing(1.0 / 60.0);
        assert_eq!(s.smoothed, [1.0; 4]);
        s.doc_value = [0.0; 4];
        s.smoothing_ms = 50.0;
        s.step_smoothing(1.0 / 60.0);
        assert!(s.smoothed[0] > 0.0 && s.smoothed[0] < 1.0);
        for _ in 0..600 {
            s.step_smoothing(1.0 / 60.0);
        }
        assert!(s.smoothed[0] < 1e-6);
    }

    #[test]
    fn table_bounds() {
        let mut t = SlotTable::new(vec![SlotState::default(); 3].into_boxed_slice());
        assert_eq!(t.len(), 3);
        assert!(t.get(SlotId(2)).is_some());
        assert!(t.get(SlotId(3)).is_none());
        if let Some(s) = t.get_mut(SlotId(0)) {
            s.doc_value = [5.0; 4];
        }
        assert_eq!(t.as_slice()[0].doc_value, [5.0; 4]);
    }
}
