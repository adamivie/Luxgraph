//! Dirty tracking for incremental compiles (01 §7.2, SC-03-7, SC-06-4).
//!
//! Command handlers *declare* what they changed by returning a [`DirtySet`]; the Control thread
//! merges the sets of every applied batch and hands the accumulated set to the Compiler with
//! the next `CompileJob`. The Compiler expands it through the static dependency table of
//! 01 §7.2 (stage → graph masks → output plan, …).
//!
//! The types are data only (no runtime dependencies) so that every crate that declares or
//! consumes dirt can name them: `lux-commands` (handlers), `lux-stage` (incremental stage
//! compile from [`StageDirtyDetail`]) and `lux-engine` (Compiler).
//!
//! Owner: compiler agent (M1a). `value_updates` feeds the value-only fast path (01 §7.3).

use std::collections::BTreeSet;

use bitflags::bitflags;
use lux_core::id::{CanvasId, ControllerId, GraphId, PropId, TrackId};

use crate::doc::stage::EmitterId;
use crate::path::ParamPath;

bitflags! {
    /// Coarse classes of change (01 §7.2). A class set without the matching id sets means "all
    /// entities of that class".
    #[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
    pub struct DirtyClass: u32 {
        /// A param default changed with no structural effect: value-only fast path
        /// (`ControlEvent::SetDocValue`), no compile.
        const VALUE_ONLY  = 1 << 0;
        /// Parameters were added or removed (node add/remove, macro add): new `ParamTable`.
        const PARAM_TABLE = 1 << 1;
        /// Pixel positions, topology or props changed: `StageCompiler::compile` (see
        /// [`DirtySet::stage`] for the geometry/topology/membership split).
        const STAGE       = 1 << 2;
        /// Canvases or projections changed.
        const CANVAS      = 1 << 3;
        /// Graphs changed (see [`DirtySet::graphs`]).
        const GRAPH       = 1 << 4;
        /// Track/bus/send topology, blend modes or inserts changed.
        const MIXER       = 1 << 5;
        /// Modulators or mod routes changed (05, M2).
        const MODULATION  = 1 << 6;
        /// MIDI/OSC/HID mapping table changed (05, M2).
        const MAPPING     = 1 << 7;
        /// Controllers, ports, universes or colour-pipeline params changed (see
        /// [`DirtySet::controllers`]).
        const OUTPUT_PLAN = 1 << 8;
        /// Surfaces changed (03, M3).
        const SURFACES    = 1 << 9;
        /// Timeline or automation changed (06, M4; see [`DirtySet::arrangement`]).
        const ARRANGEMENT = 1 << 10;
        /// Render rate, backend or global colour settings changed. A render-rate-only change
        /// is applied with `ControlEvent::SetRate` and needs no recompile.
        const SETTINGS    = 1 << 11;
        /// Assets were registered, removed or relinked.
        const ASSETS      = 1 << 12;
    }
}

/// Stage detail of a dirty set (03 §16.2, SC-03-7).
///
/// * `geometry` only (no `topology`, no `membership`): positions changed, `GeometryVersion`
///   bumps, uniform-only fast path (no state remap, no output plan rebuild).
/// * `topology`: the PixelTable index space changed (`TopologyVersion` bump): per-pixel state
///   remap at swap (`PixelRemapJob`) and output plans of affected controllers.
/// * `membership`: groups/tags/selections changed: selection masks in graph programs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StageDirtyDetail {
    /// Emitters whose positions changed.
    pub geometry: BTreeSet<EmitterId>,
    /// The PixelTable topology (index space) changed.
    pub topology: bool,
    /// Group/tag/selection membership changed.
    pub membership: bool,
    /// Canvases whose definition changed (M1e; 03 §10). Geometry edits re-project every
    /// canvas without listing it here.
    pub canvases: BTreeSet<CanvasId>,
}

impl StageDirtyDetail {
    /// True if nothing stage-related is dirty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.geometry.is_empty() && !self.topology && !self.membership && self.canvases.is_empty()
    }

    /// True if only positions changed (the geometry fast path applies).
    #[must_use]
    pub fn is_geometry_only(&self) -> bool {
        !self.geometry.is_empty() && !self.topology && !self.membership && self.canvases.is_empty()
    }

    /// Union with `other`.
    pub fn merge(&mut self, other: &Self) {
        self.geometry.extend(other.geometry.iter().copied());
        self.topology |= other.topology;
        self.membership |= other.membership;
        self.canvases.extend(other.canvases.iter().copied());
    }
}

/// Arrangement detail of a dirty set (06 §5.4, SC-06-4). The arrangement arrives in M4; the
/// struct exists so `DirtySet` keeps its shape. Lane and lane-group ids are added
/// (additively) with the arrangement document types.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ArrDirtyDetail {
    /// The tempo map or meters changed.
    pub tempo: bool,
    /// Track lanes whose clips or automation changed.
    pub lanes: BTreeSet<TrackId>,
    /// Markers changed.
    pub markers: bool,
}

impl ArrDirtyDetail {
    /// True if nothing arrangement-related is dirty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.tempo && self.lanes.is_empty() && !self.markers
    }

    /// Union with `other`.
    pub fn merge(&mut self, other: &Self) {
        self.tempo |= other.tempo;
        self.lanes.extend(other.lanes.iter().copied());
        self.markers |= other.markers;
    }
}

/// What a batch of commands changed (01 §7.2). Produced by handlers (`Applied::dirty`), merged
/// by Control, consumed by the Compiler.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DirtySet {
    /// Coarse classes.
    pub classes: DirtyClass,
    /// Graphs whose content changed (with [`DirtyClass::GRAPH`]).
    pub graphs: BTreeSet<GraphId>,
    /// Controllers whose output plan must be rebuilt (with [`DirtyClass::OUTPUT_PLAN`]).
    pub controllers: BTreeSet<ControllerId>,
    /// Props that changed (with [`DirtyClass::STAGE`]).
    pub props: BTreeSet<PropId>,
    /// Stage detail (SC-03-7).
    pub stage: StageDirtyDetail,
    /// Arrangement detail (SC-06-4).
    pub arrangement: ArrDirtyDetail,
    /// Value-only updates for the fast path (01 §7.3): parameter path and its new document
    /// value as JSON (encoded to `[f32; 4]` on Control with the current `ParamTable`'s
    /// `ParamMetaRt::encode_json`). Later entries for the same path supersede earlier ones.
    pub value_updates: Vec<(ParamPath, serde_json::Value)>,
}

impl DirtySet {
    /// An empty set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// True if nothing is dirty and there are no value updates.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.classes.is_empty()
            && self.graphs.is_empty()
            && self.controllers.is_empty()
            && self.props.is_empty()
            && self.stage.is_empty()
            && self.arrangement.is_empty()
            && self.value_updates.is_empty()
    }

    /// True if a compile is needed (any class other than [`DirtyClass::VALUE_ONLY`], or any
    /// structural detail).
    #[must_use]
    pub fn needs_compile(&self) -> bool {
        !(self.classes - DirtyClass::VALUE_ONLY).is_empty()
            || !self.graphs.is_empty()
            || !self.controllers.is_empty()
            || !self.props.is_empty()
            || !self.stage.is_empty()
            || !self.arrangement.is_empty()
    }

    /// Union with `other`. Value updates are appended in order (later wins per path when the
    /// fast path applies them).
    pub fn merge(&mut self, other: &Self) {
        self.classes |= other.classes;
        self.graphs.extend(other.graphs.iter().copied());
        self.controllers.extend(other.controllers.iter().copied());
        self.props.extend(other.props.iter().copied());
        self.stage.merge(&other.stage);
        self.arrangement.merge(&other.arrangement);
        self.value_updates
            .extend(other.value_updates.iter().cloned());
    }

    /// Takes the value updates out (Control applies them right after the batch, 01 §7.3),
    /// leaving the structural part to accumulate for the Compiler.
    pub fn take_value_updates(&mut self) -> Vec<(ParamPath, serde_json::Value)> {
        let v = std::mem::take(&mut self.value_updates);
        if !self.needs_compile() {
            self.classes.remove(DirtyClass::VALUE_ONLY);
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_only_needs_no_compile() {
        let mut d = DirtySet::new();
        d.classes |= DirtyClass::VALUE_ONLY;
        d.value_updates
            .push((ParamPath::master_intensity(), serde_json::json!(0.5)));
        assert!(!d.is_empty());
        assert!(!d.needs_compile());
        let v = d.take_value_updates();
        assert_eq!(v.len(), 1);
        assert!(d.is_empty());
    }

    #[test]
    fn merge_is_union() {
        let mut a = DirtySet::new();
        a.classes |= DirtyClass::STAGE;
        a.stage.topology = true;
        let mut b = DirtySet::new();
        b.classes |= DirtyClass::MIXER;
        b.stage.membership = true;
        a.merge(&b);
        assert!(a.classes.contains(DirtyClass::STAGE | DirtyClass::MIXER));
        assert!(a.stage.topology && a.stage.membership);
        assert!(a.needs_compile());
        assert!(!a.stage.is_geometry_only());
    }
}
