//! M1c-C1 X2: `materialize_converter` turns an edge's hidden auto-converter chain into real
//! nodes with exactly the ids the compiler gave the hidden nodes, so the compiled program is
//! the same node for node (same ids and types: the converters' state carries over through the
//! recompile, `migrate_into` keys state by node id and type), and an undo restores the edge.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use lux_commands::{
    ClientId, Command, CommandEnvelope, CommandProcessor, Origin, ProcessorConfig, UndoPolicy,
    UndoScope,
};
use lux_core::IdGen;
use lux_core::id::{GraphId, NodeId};
use lux_engine::engine::prepare_document;
use lux_engine::service::RegistryCatalog;
use lux_engine::{EngineOptions, GpuMode};
use lux_graph::NodeRegistry;
use lux_model::Document;
use serde_json::json;

const G1: &str = "01JFG000000000000000GR0001";

fn example() -> Document {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/first-light");
    lux_model::load_project(&root).unwrap().document
}

fn envelope(seq: u64, commands: Vec<Command>) -> CommandEnvelope {
    CommandEnvelope {
        client: ClientId(1),
        seq,
        commands,
        label: None,
        undo: UndoPolicy::Record,
        group: None,
        base_rev: None,
        dry_run: false,
        force: false,
    }
}

fn command(v: serde_json::Value) -> Command {
    serde_json::from_value(v).unwrap()
}

/// `(id, type)` of every node of the compiled program of `graph`, sorted.
fn program_nodes(doc: &Document, graph: GraphId) -> Vec<(NodeId, String)> {
    let mut opts = EngineOptions::new("examples/first-light");
    opts.gpu = GpuMode::Off;
    let prepared = prepare_document(&opts, doc.clone(), Vec::new()).unwrap();
    let show = prepared.show();
    let program = show
        .graphs
        .iter()
        .find(|p| p.graph == graph)
        .expect("program of the graph");
    let mut out: Vec<(NodeId, String)> = program
        .nodes
        .iter()
        .map(|n| (n.id, n.ty.0.to_string()))
        .collect();
    out.sort();
    out
}

#[test]
fn materialize_keeps_converter_state() {
    let g: GraphId = G1.parse().unwrap();
    let gradient = NodeId::from_u128(0x6ead);
    let edge = "01JFG000000000000000ED0C01";
    let doc = example();
    let output = doc.graphs[&g]
        .nodes
        .values()
        .find(|n| n.ty.0 == "lux.struct.graph_output@1")
        .expect("graph output")
        .id;
    let into_output: Vec<_> = doc.graphs[&g]
        .edges
        .values()
        .filter(|e| e.to.node == output)
        .map(|e| e.id)
        .collect();

    let catalog = RegistryCatalog(Arc::new(NodeRegistry::builtin()));
    let mut p = CommandProcessor::new(
        doc,
        ProcessorConfig::default(),
        IdGen::deterministic(1, 1_700_000_000_000),
    );
    // A field generator wired into a texture input (`conv.project`): the compiler inserts a
    // hidden converter node (`field → texture`) on that edge.
    let project = NodeId::from_u128(0x9e0);
    let mut setup = vec![
        command(json!({"kind": "graph", "args": {
            "op": "add_node", "graph": g,
            "node": {"id": gradient, "ty": "lux.gen.gradient@1", "pos": [0.0, 0.0]}
        }})),
        command(json!({"kind": "graph", "args": {
            "op": "add_node", "graph": g,
            "node": {"id": project, "ty": "lux.conv.project@1", "pos": [100.0, 0.0]}
        }})),
    ];
    for e in &into_output {
        setup.push(command(
            json!({"kind": "graph", "args": {"op": "disconnect", "graph": g, "edge": e}}),
        ));
    }
    setup.push(command(
        json!({"kind": "graph", "args": {"op": "connect", "graph": g,
        "edge": {"id": edge, "from": {"node": gradient, "port": {"Out": "out"}},
                 "to": {"node": project, "port": {"In": "in"}}}}}),
    ));
    setup.push(command(
        json!({"kind": "graph", "args": {"op": "connect", "graph": g,
        "edge": {"from": {"node": project, "port": {"Out": "out"}},
                 "to": {"node": output, "port": {"In": "in"}}}}}),
    ));
    p.apply(
        envelope(1, setup),
        &Origin::system(),
        &catalog,
        false,
        Instant::now(),
    )
    .unwrap();
    let hidden = program_nodes(p.doc(), g);
    let before_nodes = p.doc().graphs[&g].nodes.len();
    let converters: Vec<&(NodeId, String)> = hidden
        .iter()
        .filter(|(id, _)| !p.doc().graphs[&g].nodes.contains_key(id))
        .collect();
    assert!(
        !converters.is_empty(),
        "the edge needs a converter: {hidden:?}"
    );

    let out = p
        .apply(
            envelope(
                2,
                vec![command(json!({"kind": "graph", "args": {
                    "op": "materialize_converter", "graph": g, "edge": edge
                }}))],
            ),
            &Origin::system(),
            &catalog,
            false,
            Instant::now(),
        )
        .unwrap();
    assert!(out.patch.is_some());
    let after = p.doc().graphs[&g].clone();
    // The hidden nodes are now document nodes with the same ids and types.
    for (id, ty) in &converters {
        let n = after.nodes.get(id).expect("materialized converter");
        assert_eq!(&n.ty.0.to_string(), ty);
    }
    assert!(!after.edges.keys().any(|e| e.to_string() == edge));
    // The compiled program is node for node the same: the state carries over.
    assert_eq!(program_nodes(p.doc(), g), hidden);

    // Undo restores the edge and the hidden chain.
    p.undo(
        UndoScope::Global,
        &Origin::system(),
        &catalog,
        Instant::now(),
    )
    .unwrap();
    assert_eq!(p.doc().graphs[&g].nodes.len(), before_nodes);
    assert!(
        p.doc().graphs[&g]
            .edges
            .keys()
            .any(|e| e.to_string() == edge)
    );
    assert_eq!(program_nodes(p.doc(), g), hidden);
}

/// The seeded graph's output wire (the blend's colour field into the `Frame` output) shows a
/// Rasterize glyph, but the output rasterizes in place: the compiler inserts no node, so there
/// is nothing to materialize and the command is refused without touching the document.
#[test]
fn a_node_less_rasterize_is_not_materialized() {
    let g: GraphId = G1.parse().unwrap();
    let doc = example();
    let hidden = program_nodes(&doc, g);
    assert!(
        hidden
            .iter()
            .all(|(id, _)| doc.graphs[&g].nodes.contains_key(id)),
        "no hidden node: {hidden:?}"
    );
    let catalog = RegistryCatalog(Arc::new(NodeRegistry::builtin()));
    let mut p = CommandProcessor::new(
        doc.clone(),
        ProcessorConfig::default(),
        IdGen::deterministic(1, 1_700_000_000_000),
    );
    let err = p
        .apply(
            envelope(
                1,
                vec![command(json!({"kind": "graph", "args": {
                    "op": "materialize_converter", "graph": g, "edge": "01JFG000000000000000ED0003"
                }}))],
            ),
            &Origin::system(),
            &catalog,
            false,
            Instant::now(),
        )
        .expect_err("nothing to materialize");
    assert!(
        format!("{err:?}").contains("needs no converter node"),
        "{err:?}"
    );
    assert_eq!(p.doc().graphs[&g].nodes.len(), doc.graphs[&g].nodes.len());
}
