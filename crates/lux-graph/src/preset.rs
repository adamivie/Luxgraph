//! Node and graph presets (02 §16): named param snapshots applied as one undoable command;
//! structural params in a preset trigger a recompile, value params do not.
//!
//! A param is *live* when its descriptor is modulatable (it owns a 01 slot and is written
//! through the `ParamTable`); every other param is structural. A preset is
//! [`PresetEffect::ValuesOnly`] when every value it sets is live, or equal to the node's
//! current value.

use lux_core::id::NodeId;
use lux_model::doc::graph::{Graph, ParamKey, ParamValue};
use smol_str::SmolStr;

use crate::registry::NodeRegistry;

/// A preset: param values keyed by node-local param key.
#[derive(Clone, Debug, PartialEq)]
pub struct NodePreset {
    /// Display name.
    pub name: SmolStr,
    /// Values.
    pub values: Box<[(ParamKey, ParamValue)]>,
}

/// Effect of applying a preset.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PresetEffect {
    /// Only live params changed: ParamTable writes.
    ValuesOnly,
    /// A structural param changed: recompile.
    Structural,
}

/// Classify a preset against the node's descriptor. Unknown nodes, unknown types and
/// unknown param keys classify as [`PresetEffect::Structural`] (the compile reports them).
#[must_use]
pub fn classify(
    graph: &Graph,
    registry: &NodeRegistry,
    node: NodeId,
    preset: &NodePreset,
) -> PresetEffect {
    let Some(inst) = graph.nodes.get(&node) else {
        return PresetEffect::Structural;
    };
    let Some(ty) = registry.get(&inst.ty) else {
        return PresetEffect::Structural;
    };
    let desc = ty.descriptor();
    for (k, v) in preset.values.iter() {
        let Some(pd) = desc.params.iter().find(|p| p.key == k.0.as_str()) else {
            return PresetEffect::Structural;
        };
        if !pd.modulatable && inst.params.get(k) != Some(v) {
            return PresetEffect::Structural;
        }
    }
    PresetEffect::ValuesOnly
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    #[test]
    fn live_vs_structural() {
        let reg = NodeRegistry::builtin();
        let n = NodeId::from_u128(1);
        let g: Graph = serde_json::from_value(json!({
            "schema": "luxgraph/graph@1.0.0",
            "id": lux_core::id::GraphId::from_u128(1).to_string(),
            "nodes": {n.to_string(): {"id": n.to_string(), "ty": "lux.gen.rainbow@1", "params": {"mode": "x"}}},
        }))
        .unwrap();
        let desc = reg.get(&g.nodes[&n].ty).unwrap().descriptor();
        let live = desc.params.iter().find(|p| p.modulatable).unwrap().key;
        let structural = desc.params.iter().find(|p| !p.modulatable).unwrap().key;
        let p = |k: &str, v: serde_json::Value| NodePreset {
            name: "p".into(),
            values: vec![(ParamKey(k.into()), ParamValue(v))].into(),
        };
        assert_eq!(
            classify(&g, &reg, n, &p(live, json!(0.3))),
            PresetEffect::ValuesOnly
        );
        assert_eq!(
            classify(&g, &reg, n, &p(structural, json!("y"))),
            PresetEffect::Structural
        );
        assert_eq!(
            classify(&g, &reg, n, &p(structural, json!("x"))),
            PresetEffect::ValuesOnly
        );
        assert_eq!(
            classify(&g, &reg, n, &p("nope", json!(1))),
            PresetEffect::Structural
        );
        assert_eq!(
            classify(&g, &reg, NodeId::from_u128(9), &p(live, json!(1))),
            PresetEffect::Structural
        );
    }
}
