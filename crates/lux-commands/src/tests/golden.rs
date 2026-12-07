//! Golden wire shapes (01 §6.3, §10.5).

use std::time::Instant;

use serde_json::json;

use super::*;

#[test]
fn doc_patch_wire_shape() {
    let mut p = processor();
    let out = apply_at(
        &mut p,
        3,
        42,
        vec![cmd(
            json!({"kind": "set", "args": {"path": "/mixer/master/intensity", "value": 0.5}}),
        )],
        Instant::now(),
    )
    .unwrap();
    let patch = serde_json::to_value(out.patch.unwrap()).unwrap();
    assert_eq!(
        patch,
        json!({
            "rev": 1,
            "base_rev": 0,
            "origin": {"client": 3, "kind": "studio", "label": "Set intensity", "seq": 42},
            "ops": [{"op": "replace", "path": "/mixer/master/intensity", "value": 0.5}]
        })
    );
    let result = serde_json::to_value(&out.result).unwrap();
    assert_eq!(
        result,
        json!({"rev": 1, "created": [], "undo_entry": 1, "diagnostics": []})
    );
}

#[test]
fn remove_node_patch_ops() {
    let mut p = processor();
    let out = apply_at(
        &mut p,
        1,
        1,
        vec![cmd(
            json!({"kind": "graph", "args": {"op": "remove_node", "graph": G1, "node": ND2}}),
        )],
        Instant::now(),
    )
    .unwrap();
    let ops = serde_json::to_value(out.patch.unwrap().ops).unwrap();
    assert_eq!(
        ops,
        json!([
            {"op": "remove", "path": format!("/graphs/{G1}/edges/01JFG000000000000000ED0002")},
            {"op": "remove", "path": format!("/graphs/{G1}/nodes/{ND2}")}
        ])
    );
}
