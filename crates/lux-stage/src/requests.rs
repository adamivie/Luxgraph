//! Stage requests from graph programs (03 §9.1, §17.2 step 5; 02 §15.3 `buffer_style_override`).
//!
//! The default buffer set (every emitter in its own style, every group and subprop) is always
//! compiled. A graph program that needs something else asks for it: an extra buffer set in a
//! different style (`buffer_style_override`), a canvas, or the kNN table. The requests of a
//! show travel with the compile job ([`crate::StageCompiler::compile_with`]); a program that
//! discovers a request while it is being compiled gets the set at once from
//! [`crate::StageCompiler::ensure`], so one job produces a consistent show.
//!
//! **Diagnostics:** a request naming a canvas, group, subprop or emitter that does not exist
//! is answered with nothing and `S0140` (canvas) or `S0141` (buffer target), warnings
//! targeting the request; a kNN request on a stage whose `knn_k` is 0 is answered by a
//! table of [`REQUESTED_KNN_K`] neighbours (`S0142`, info), because a program that reads
//! neighbours must not silently read none.

use lux_core::Diagnostic;
use lux_core::id::{CanvasId, GroupId};
use smallvec::SmallVec;

use crate::buffer::{BufferColumns, BufferKey, BufferTarget, buffer_for};
use crate::doc::{BufferStyle, EmitterId, Stage, SubPropId};
use crate::pixel_table::PixelTable;

/// Neighbour count used for a kNN request when the stage disabled kNN (`knn_k = 0`).
pub const REQUESTED_KNN_K: u8 = 6;

/// What a buffer request covers.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum RequestTarget {
    /// Every emitter of the table, each as its own buffer (the per-emitter override a node
    /// with `buffer_style_override` evaluates over its domain).
    EachEmitter,
    /// One emitter.
    Emitter(EmitterId),
    /// A group (the style is applied as `GroupBufferStyle::Style`).
    Group(GroupId),
    /// A subprop (the style is applied as `SubPropBuffer::Style`).
    SubProp(SubPropId),
}

/// An extra buffer set: `target` presented in `style`.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct BufferRequest {
    /// Target.
    pub target: RequestTarget,
    /// Style.
    pub style: BufferStyle,
}

/// Everything the graph programs of a show ask the stage for beyond the defaults.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StageRequests {
    /// Extra buffer sets (deduplicated, in first-request order).
    pub buffers: SmallVec<[BufferRequest; 2]>,
    /// Canvases the programs sample (every canvas is compiled; unknown ids are reported).
    pub canvases: SmallVec<[CanvasId; 2]>,
    /// Some program reads neighbours.
    pub knn: bool,
}

impl StageRequests {
    /// No requests.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `true` if nothing beyond the defaults is requested.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buffers.is_empty() && self.canvases.is_empty() && !self.knn
    }

    /// Adds a buffer request (no-op if an equal one exists).
    pub fn request_buffer(&mut self, r: BufferRequest) {
        if !self.buffers.contains(&r) {
            self.buffers.push(r);
        }
    }

    /// Adds a canvas request (no-op if present).
    pub fn request_canvas(&mut self, c: CanvasId) {
        if !self.canvases.contains(&c) {
            self.canvases.push(c);
        }
    }

    /// Merges `other` into `self`.
    pub fn merge(&mut self, other: &Self) {
        for b in &other.buffers {
            self.request_buffer(*b);
        }
        for c in &other.canvases {
            self.request_canvas(*c);
        }
        self.knn |= other.knn;
    }
}

/// The compiled answer to one [`BufferRequest`].
#[derive(Clone, Debug, PartialEq)]
pub struct RequestedBuffers {
    /// The request.
    pub request: BufferRequest,
    /// One buffer per concrete target (one for a group/subprop/emitter, one per emitter for
    /// [`RequestTarget::EachEmitter`]), ascending by target.
    pub sets: Vec<(BufferTarget, BufferColumns)>,
}

impl RequestedBuffers {
    /// The buffer of `target` in this set.
    #[must_use]
    pub fn get(&self, target: BufferTarget) -> Option<&BufferColumns> {
        self.sets
            .binary_search_by(|(t, _)| t.cmp(&target))
            .ok()
            .and_then(|i| self.sets.get(i))
            .map(|(_, b)| b)
    }
}

/// Concrete targets of `target`; `None` if it names something that does not exist.
fn concrete(stage: &Stage, table: &PixelTable, target: RequestTarget) -> Option<Vec<BufferTarget>> {
    match target {
        RequestTarget::EachEmitter => Some(
            table
                .emitter_ids
                .iter()
                .map(|e| BufferTarget::Emitter(*e))
                .collect(),
        ),
        RequestTarget::Emitter(e) => table
            .emitter_ids
            .contains(&e)
            .then(|| vec![BufferTarget::Emitter(e)]),
        RequestTarget::Group(g) => stage
            .groups
            .contains_key(&g)
            .then(|| vec![BufferTarget::Group(g)]),
        RequestTarget::SubProp(s) => stage
            .subprops
            .get(&s)
            .map(|sp| vec![BufferTarget::SubProp(sp.prop, s)]),
    }
}

/// Builds one buffer request, or `None` (with `S0141`) for an unknown target.
#[must_use]
pub fn build_request(
    stage: &Stage,
    table: &PixelTable,
    request: &BufferRequest,
    diags: &mut Vec<Diagnostic>,
) -> Option<RequestedBuffers> {
    let Some(mut targets) = concrete(stage, table, request.target) else {
        diags.push(Diagnostic::warning(
            "S0141",
            format!(
                "a graph program requests a buffer of {:?}, which does not exist; it reads no buffer coordinates",
                request.target
            ),
        ));
        return None;
    };
    targets.sort_unstable();
    targets.dedup();
    let sets = targets
        .into_iter()
        .map(|target| {
            let key = BufferKey {
                target,
                style: request.style,
            };
            (target, buffer_for(stage, table, &key))
        })
        .collect();
    Some(RequestedBuffers {
        request: *request,
        sets,
    })
}

/// Builds every buffer request and reports unknown canvases.
#[must_use]
pub fn build_requests(
    stage: &Stage,
    table: &PixelTable,
    requests: &StageRequests,
    diags: &mut Vec<Diagnostic>,
) -> Vec<RequestedBuffers> {
    for c in &requests.canvases {
        if !stage.canvases.contains_key(c) {
            diags.push(
                Diagnostic::warning(
                    "S0140",
                    format!(
                        "a graph program samples canvas {c}, which does not exist; it falls back to the default canvas"
                    ),
                )
                .with_target(format!("/stage/canvases/{c}")),
            );
        }
    }
    requests
        .buffers
        .iter()
        .filter_map(|r| build_request(stage, table, r, diags))
        .collect()
}

/// The kNN neighbour count to build: `knn_k`, or [`REQUESTED_KNN_K`] when kNN is requested on
/// a stage that disabled it (with `S0142`).
#[must_use]
pub fn knn_k(stage: &Stage, requests: &StageRequests, diags: &mut Vec<Diagnostic>) -> u8 {
    let k = stage.settings.knn_k;
    if k == 0 && requests.knn {
        diags.push(
            Diagnostic::info(
                "S0142",
                format!(
                    "a graph program reads pixel neighbours but kNN is off (knn_k = 0); a {REQUESTED_KNN_K}-neighbour table is built for it"
                ),
            )
            .with_target("/stage/settings/knn_k"),
        );
        REQUESTED_KNN_K
    } else {
        k
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use crate::StageCompiler;
    use crate::doc::{BufferBase, BufferTransform};
    use crate::test_util::{line, matrix, pid, stage};

    fn single() -> BufferStyle {
        BufferStyle {
            base: BufferBase::Single,
            transform: BufferTransform::None,
            ..BufferStyle::default()
        }
    }

    #[test]
    fn requests_deduplicate_and_merge() {
        let mut a = StageRequests::new();
        assert!(a.is_empty());
        let r = BufferRequest {
            target: RequestTarget::EachEmitter,
            style: single(),
        };
        a.request_buffer(r);
        a.request_buffer(r);
        let mut b = StageRequests::new();
        b.request_buffer(r);
        b.knn = true;
        b.request_canvas(CanvasId::from_u128(4));
        a.merge(&b);
        assert_eq!(a.buffers.len(), 1);
        assert_eq!(a.canvases.len(), 1);
        assert!(a.knn && !a.is_empty());
    }

    #[test]
    fn each_emitter_override_equals_buffer_for_per_emitter() {
        let s = stage(vec![matrix(1, "M", 3, 4, 1), line(2, "L", 5, 1, &[])]);
        let c = StageCompiler::new().compile(&s);
        let r = BufferRequest {
            target: RequestTarget::EachEmitter,
            style: single(),
        };
        let mut d = Vec::new();
        let set = build_request(&s, c.table(), &r, &mut d).unwrap();
        assert!(d.is_empty());
        assert_eq!(set.sets.len(), 2);
        let m = set
            .get(BufferTarget::Emitter(EmitterId::Prop(pid(1))))
            .unwrap();
        // Single: wire index along x, one row.
        assert_eq!((m.w, m.h), (12, 1));
        assert_eq!(
            m,
            &buffer_for(
                &s,
                c.table(),
                &BufferKey {
                    target: BufferTarget::Emitter(EmitterId::Prop(pid(1))),
                    style: single(),
                }
            )
        );
        // The default set is untouched: the matrix keeps its native 4 × 3 grid.
        let native = &c.buffers.by_target[&BufferTarget::Emitter(EmitterId::Prop(pid(1)))];
        assert_ne!((native.w, native.h), (12, 1));
    }

    #[test]
    fn unknown_targets_and_canvases_are_reported() {
        let s = stage(vec![line(1, "L", 5, 1, &[])]);
        let c = StageCompiler::new().compile(&s);
        let mut req = StageRequests::new();
        req.request_buffer(BufferRequest {
            target: RequestTarget::Group(GroupId::from_u128(9)),
            style: single(),
        });
        req.request_canvas(CanvasId::from_u128(3));
        let mut d = Vec::new();
        assert!(build_requests(&s, c.table(), &req, &mut d).is_empty());
        assert!(d.iter().any(|d| d.code == "S0141"));
        assert!(d.iter().any(|d| d.code == "S0140"));
    }

    #[test]
    fn knn_requests_override_a_disabled_table() {
        let mut s = stage(vec![line(1, "L", 5, 1, &[])]);
        let mut req = StageRequests::new();
        let mut d = Vec::new();
        assert_eq!(knn_k(&s, &req, &mut d), s.settings.knn_k);
        s.settings.knn_k = 0;
        assert_eq!(knn_k(&s, &req, &mut d), 0);
        assert!(d.is_empty());
        req.knn = true;
        assert_eq!(knn_k(&s, &req, &mut d), REQUESTED_KNN_K);
        assert!(d.iter().any(|d| d.code == "S0142"));
    }
}
