//! M1c-C1 §3.7: user-facing diagnostic messages name graphs, nodes and tracks, never by a
//! bare ULID (ids stay in `target` / `related`). The showcase and first-light projects are
//! compiled as they are and with provoked problems (a misspelled node type, a track whose
//! graph is missing, a node inside a subgraph), and every message is checked.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;

use lux_api::proto::{GraphDiagnosticsParams, GraphDiagnosticsResult};
use lux_core::id::{GraphId, NodeId};
use lux_engine::engine::prepare_document;
use lux_engine::names::contains_ulid;
use lux_engine::{EngineOptions, GpuMode};
use lux_graph::caps::BackendKind;
use lux_graph::model::{NodeTypeRef, SubgraphRef};
use lux_model::Document;

fn load(name: &str) -> Document {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name);
    lux_model::load_project(&root).unwrap().document
}

/// Every compile message of `doc` (CPU backend).
fn messages(doc: &Document) -> Vec<(String, Option<String>)> {
    let mut opts = EngineOptions::new("examples/first-light");
    opts.gpu = GpuMode::Off;
    let prepared = prepare_document(&opts, doc.clone(), Vec::new()).unwrap();
    prepared
        .show()
        .diagnostics
        .iter()
        .map(|d| (d.message.clone(), d.target.clone()))
        .collect()
}

fn assert_named(what: &str, msgs: &[(String, Option<String>)]) {
    for (m, target) in msgs {
        assert!(
            !contains_ulid(m),
            "{what}: a message shows an id: {m:?} (target {target:?})"
        );
    }
}

#[test]
fn showcase_messages_use_names() {
    for name in ["neon-garden", "first-light"] {
        assert_named(name, &messages(&load(name)));
    }
}

#[test]
fn provoked_problems_are_named() {
    let mut doc = load("first-light");
    let gid: GraphId = "01JFG000000000000000GR0001".parse().unwrap();
    let nid: NodeId = "01JFG000000000000000ND0001".parse().unwrap();
    // A misspelled node type at the root and inside an inline subgraph.
    let g = Arc::make_mut(doc.graphs.get_mut(&gid).unwrap());
    let mut host = g.nodes.get(&nid).unwrap().clone();
    g.nodes.get_mut(&nid).unwrap().ty = NodeTypeRef("lux.gen.rainbo@1".into());
    let mut inner = g.clone();
    inner.id = GraphId::from_u128(0x1_0001);
    inner.name = "Inner FX".into();
    host.id = NodeId::from_u128(0x4057);
    host.ty = NodeTypeRef(lux_graph::subgraph::SUBGRAPH.into());
    host.label = Some("FX".into());
    host.params = Default::default();
    host.subgraph = Some(SubgraphRef::Inline(Box::new(inner)));
    g.nodes.insert(host.id, host);
    let msgs = messages(&doc);
    assert!(
        msgs.iter().any(|(m, _)| m.contains("rainbo")),
        "the misspelled type is reported: {msgs:?}"
    );
    assert_named("compile", &msgs);

    let params = GraphDiagnosticsParams {
        graph: gid.to_string(),
    };
    let r: GraphDiagnosticsResult = serde_json::from_value(
        lux_engine::graph_fixes::graph_diagnostics(&doc, &params, BackendKind::Cpu, &[]).unwrap(),
    )
    .unwrap();
    let analysis: Vec<(String, Option<String>)> = r
        .diagnostics
        .iter()
        .map(|d| (d.diagnostic.message.clone(), d.diagnostic.target.clone()))
        .collect();
    assert!(!analysis.is_empty());
    assert_named("graph.diagnostics", &analysis);

    // A track whose graph is missing.
    let mut doc = load("first-light");
    let tid = *doc.mixer.tracks.keys().next().unwrap();
    let mut track = doc.mixer.tracks[&tid].clone();
    let fixed = track.fixed_clip.as_mut().expect("a fixed clip");
    fixed.graph = GraphId::from_u128(0xdead);
    doc.mixer.tracks.insert(tid, track);
    let msgs = messages(&doc);
    assert!(
        msgs.iter()
            .any(|(m, _)| m.contains("its graph is not in the document")),
        "{msgs:?}"
    );
    assert_named("missing graph", &msgs);
}
