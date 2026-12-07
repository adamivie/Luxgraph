//! Per-graph compile reuse and introspection (M1d §9, 02-1 / 02-4, 01-16, 01-10): unchanged
//! graphs are reused across compiles (counter), value edits keep the cache hit, structural
//! edits miss; reused programs render identically; `graph.types` reports resolved ports;
//! `node_tap` compiles the tapped output in and the runtime exposes it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;

use common::{Capture, TempDir, demo_project};
use lux_engine::EngineOptions;
use lux_engine::compile::ShowCompiler;
use lux_engine::prepare;
use lux_graph::registry::NodeRegistry;
use lux_ic::IcDb;
use lux_model::Document;

fn setup(name: &str) -> (ShowCompiler, Document, TempDir) {
    let cap = Capture::start();
    let dir = TempDir::new(name);
    let opts = EngineOptions::new(demo_project(dir.path(), cap.ports));
    let mut p = prepare(&opts).unwrap();
    let spare = ShowCompiler::new(NodeRegistry::builtin(), IcDb::builtin().unwrap());
    let compiler = std::mem::replace(&mut p.compiler, spare);
    (compiler, p.document.clone(), dir)
}

#[test]
fn unchanged_graphs_are_reused() {
    let (mut c, mut doc, _dir) = setup("reuse");
    let a = c.compile(&doc, 60.0).unwrap();
    let n = a.show.instances.len() as u32;
    assert!(n > 0, "demo has graph instances");
    let b = c.compile(&doc, 60.0).unwrap();
    let s = c.reuse_stats();
    assert_eq!((s.hits, s.misses), (n, 0), "{s:?}");
    // Reused programs are equivalent: same kernels, same slots.
    for (x, y) in a.show.graphs.iter().zip(b.show.graphs.iter()) {
        assert_eq!(x.kernels.len(), y.kernels.len());
        assert_eq!(x.params.slot_ids, y.params.slot_ids);
        assert_eq!(x.steps.len(), y.steps.len());
    }
    assert_eq!(a.show.params.len(), b.show.params.len());

    // A live value edit keeps the hit; a structural edit (new node) misses once.
    let gid = *doc.graphs.keys().next().unwrap();
    let g = Arc::make_mut(doc.graphs.get_mut(&gid).unwrap());
    let reg = NodeRegistry::builtin();
    let live = g.nodes.values_mut().find_map(|n| {
        let d = reg.get(&n.ty)?.descriptor();
        let p = d.params.iter().find(|p| {
            p.modulatable && matches!(p.kind, lux_graph::registry::ParamKind::Float { .. })
        })?;
        n.params.insert(
            lux_graph::model::ParamKey(p.key.into()),
            lux_graph::model::ParamValue(serde_json::json!(0.123)),
        );
        Some(())
    });
    c.compile(&doc, 60.0).unwrap();
    if live.is_some() {
        assert_eq!(c.reuse_stats().misses, 0, "value edit must not recompile");
    }
    let g = Arc::make_mut(doc.graphs.get_mut(&gid).unwrap());
    let id = lux_core::id::NodeId::from_u128(0xfeed);
    g.nodes.insert(
        id,
        serde_json::from_value(serde_json::json!({"id": id.to_string(), "ty": "lux.gen.solid@1"}))
            .unwrap(),
    );
    c.compile(&doc, 60.0).unwrap();
    let s = c.reuse_stats();
    assert!(s.misses >= 1, "{s:?}");
    assert!(s.total_hits >= u64::from(n));
}

#[test]
fn graph_types_and_node_tap() {
    let (mut c, doc, _dir) = setup("types");
    let swap = c.compile(&doc, 60.0).unwrap();
    let prog = swap.show.graphs.first().unwrap().clone();
    let v = lux_engine::backend::graph_types(
        &swap.show,
        &lux_api::proto::GraphTypesParams {
            graph: prog.graph.to_string(),
            instance: None,
        },
    )
    .unwrap();
    let r: lux_api::proto::GraphTypesResult = serde_json::from_value(v).unwrap();
    assert!(!r.ports.is_empty());
    assert!(r.ports.iter().any(|p| p.dir == "out" && p.rate == "render"));
    assert!(
        lux_engine::backend::graph_types(
            &swap.show,
            &lux_api::proto::GraphTypesParams {
                graph: "nope".into(),
                instance: None,
            },
        )
        .is_err()
    );

    // Tap the first kernel node's output.
    let spec = prog
        .nodes
        .iter()
        .find(|n| n.kind == lux_graph::program::NodeKind::Kernel)
        .expect("demo has a kernel node");
    let reg = NodeRegistry::builtin();
    let port = reg.get(&spec.ty).unwrap().descriptor().outputs[0]
        .key
        .to_owned();
    c.set_taps(vec![(prog.graph, spec.id, port.clone())]);
    let tapped = c.compile(&doc, 60.0).unwrap();
    assert!(
        c.reuse_stats().misses >= 1,
        "tap set is part of the cache key"
    );
    let (i, gp) = tapped
        .show
        .graphs
        .iter()
        .enumerate()
        .find(|(_, g)| g.graph == prog.graph)
        .unwrap();
    assert!(gp.tap(spec.id, &port).is_some());
    let rt = &tapped.runtimes[i];
    assert!(rt.tap_frame(spec.id, &port).is_some());
}
