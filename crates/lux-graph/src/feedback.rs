//! Feedback pairs (02 §6.7): a `Feedback` node is split into `FeedbackRead` (start of frame,
//! returns last frame's value) and `FeedbackWrite` (end of frame). The pair's buffer lives in
//! persistent state `StateKey(F.id, SLOT_FEEDBACK)` (5 planes × pixels), so the read always
//! sees the value written one tick earlier; a `Field` input is rasterized first (the ordinary
//! `Field → Frame` auto-converter in front of the write's `Frame` input). Cycles through a
//! feedback pair are the only legal cycles: after the split the pair has no edge between its
//! halves.

use lux_core::id::NodeId;
use lux_model::doc::graph::{Graph, NodeInstance, NodeTypeRef, ParamKey, ParamValue, PortRef};

use crate::instance::GraphInstanceId;
use crate::state::StateKey;
use crate::subgraph::derive_u128;

/// Type ref of the user-facing feedback node (`in: Frame` → `out: Frame`, one tick late).
pub const FEEDBACK: &str = "lux.struct.feedback@1";
/// Hidden read half (no inputs; param `of` = original node id).
pub const FEEDBACK_READ: &str = "lux.struct.feedback_read@1";
/// Hidden write half (no outputs; param `of` = original node id).
pub const FEEDBACK_WRITE: &str = "lux.struct.feedback_write@1";
/// State slot of the feedback buffer.
pub const SLOT_FEEDBACK: u16 = 2;
/// Planes of the CPU feedback buffer: `r, g, b, w, a`, each `pixels` floats long, one after
/// the other (planar, not interleaved). A per-pixel remap gathers each plane separately.
pub const FEEDBACK_PLANES: u32 = 5;
/// Signature of the feedback buffer per pixel count (layout: 5 planes of `pixels` floats).
#[must_use]
pub const fn feedback_signature(pixels: u32) -> u64 {
    0xfeed_bac0_0000_0000 ^ (pixels as u64)
}

/// One split feedback node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackPair {
    /// Original node.
    pub node: NodeId,
    /// Derived id of the read half.
    pub read: NodeId,
    /// Derived id of the write half.
    pub write: NodeId,
    /// Persistent buffer key. `instance` and `signature` are placeholders (0) here: the
    /// compiler fills them for the instance and pixel count it compiles for.
    pub state: StateKey,
    /// Whether the input is a field that will be rasterized before the write (decided by the
    /// type of the producer; `false` when unknown at split time).
    pub rasterized: bool,
}

/// Split every feedback node of `graph` (02 §6.1 phase 7, before cycle detection). Edges into
/// `F.in` go to the write half; edges out of `F.out` leave the read half.
pub fn split_feedback(graph: &mut Graph) -> Vec<FeedbackPair> {
    let fb: Vec<NodeInstance> = graph
        .nodes
        .values()
        .filter(|n| n.ty.0 == FEEDBACK)
        .cloned()
        .collect();
    let mut pairs = Vec::with_capacity(fb.len());
    for f in fb {
        let read = NodeId::from_u128(derive_u128(f.id.to_u128(), 0xfb01));
        let write = NodeId::from_u128(derive_u128(f.id.to_u128(), 0xfb02));
        graph.nodes.shift_remove(&f.id);
        let half = |id: NodeId, ty: &str| {
            let mut n = f.clone();
            n.id = id;
            n.ty = NodeTypeRef(ty.into());
            n.params.clear();
            n.params.insert(
                ParamKey("of".into()),
                ParamValue(serde_json::Value::String(f.id.to_string())),
            );
            n
        };
        graph.nodes.insert(read, half(read, FEEDBACK_READ));
        graph.nodes.insert(write, half(write, FEEDBACK_WRITE));
        let ids: Vec<_> = graph.edges.keys().copied().collect();
        for id in ids {
            let Some(e) = graph.edges.get_mut(&id) else {
                continue;
            };
            if e.to.node == f.id {
                e.to = PortRef {
                    node: write,
                    port: e.to.port.clone(),
                };
            }
            if e.from.node == f.id {
                e.from = PortRef {
                    node: read,
                    port: e.from.port.clone(),
                };
            }
        }
        pairs.push(FeedbackPair {
            node: f.id,
            read,
            write,
            state: StateKey {
                instance: GraphInstanceId(0),
                node: f.id,
                slot: SLOT_FEEDBACK,
                signature: 0,
            },
            rasterized: false,
        });
    }
    pairs
}

/// The original feedback node of a read/write half (its `of` param).
#[must_use]
pub fn feedback_of(n: &NodeInstance) -> Option<NodeId> {
    n.params
        .get(&ParamKey("of".into()))
        .and_then(|v| v.0.as_str())
        .and_then(|s| s.parse().ok())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    #[test]
    fn split_rewires_edges() {
        let nid = |n: u128| NodeId::from_u128(n).to_string();
        let e = |k: u128, a: u128, b: u128| {
            let id = lux_core::id::EdgeId::from_u128(k).to_string();
            (
                id.clone(),
                json!({"id": id, "from": {"node": nid(a), "port": {"Out": "out"}},
                                "to": {"node": nid(b), "port": {"In": "in"}}}),
            )
        };
        let mut em = serde_json::Map::new();
        for (k, v) in [e(1, 1, 2), e(2, 2, 1), e(3, 2, 3)] {
            em.insert(k, v);
        }
        let mut g: Graph = serde_json::from_value(json!({
            "schema": "luxgraph/graph@1.0.0",
            "id": lux_core::id::GraphId::from_u128(1).to_string(),
            "nodes": {
                nid(1): {"id": nid(1), "ty": "lux.fx.brightness@1"},
                nid(2): {"id": nid(2), "ty": FEEDBACK},
                nid(3): {"id": nid(3), "ty": "lux.struct.graph_output@1"},
            },
            "edges": em,
        }))
        .unwrap();
        let pairs = split_feedback(&mut g);
        assert_eq!(pairs.len(), 1);
        let p = &pairs[0];
        assert!(!g.nodes.contains_key(&NodeId::from_u128(2)));
        assert_eq!(feedback_of(&g.nodes[&p.read]), Some(p.node));
        assert!(
            g.edges
                .values()
                .any(|e| e.from.node == NodeId::from_u128(1) && e.to.node == p.write)
        );
        assert_eq!(
            g.edges.values().filter(|e| e.from.node == p.read).count(),
            2
        );
        // No edge between the halves: the cycle is broken.
        assert!(
            !g.edges
                .values()
                .any(|e| e.from.node == p.read && e.to.node == p.write)
        );
    }
}
