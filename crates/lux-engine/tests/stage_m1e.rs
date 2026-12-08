//! M1e stage edits at the show-compile level: the geometry fast path (no output-plan
//! rebuild, no state remap, same topology) and per-pixel state following its pixels across a
//! topology change (`PixelRemap` keyed by `(emitter, wire)`, 03 §9.4).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Capture, TempDir, demo_project};
use lux_engine::EngineOptions;
use lux_engine::compile::ShowCompiler;
use lux_engine::prepare;
use lux_graph::registry::NodeRegistry;
use lux_graph::state::SLOT_PIXELS;
use lux_ic::IcDb;
use lux_model::Document;
use lux_model::doc::stage::EmitterId;

fn setup(name: &str) -> (ShowCompiler, Document, Capture, TempDir) {
    let cap = Capture::start();
    let dir = TempDir::new(name);
    let opts = EngineOptions::new(demo_project(dir.path(), cap.ports));
    let mut p = prepare(&opts).unwrap();
    assert_eq!(p.counts().0, 0, "project has errors");
    let spare = ShowCompiler::new(NodeRegistry::builtin(), IcDb::builtin().unwrap());
    let compiler = std::mem::replace(&mut p.compiler, spare);
    (compiler, p.document.clone(), cap, dir)
}

#[test]
fn geometry_edit_takes_the_fast_path() {
    let (mut compiler, mut doc, _cap, _dir) = setup("m1e-geom");
    let before = compiler.compile(&doc, 60.0).unwrap();
    let topo = before.show.stage.table().topo_version;
    let geom = before.show.stage.table().geom_version;
    let id = *doc.stage.props.keys().next().unwrap();
    doc.stage.props.get_mut(&id).unwrap().transform.translation[0] += 0.25;
    let after = compiler.compile(&doc, 60.0).unwrap();
    let t = after.show.stage.table();
    assert_eq!(t.topo_version, topo, "same topology");
    assert_ne!(t.geom_version, geom, "positions changed");
    assert!(after.pixel_remap.is_none(), "no state remap");
    assert_eq!(
        compiler.output_stats().compiled,
        0,
        "no output plan was rebuilt"
    );
    assert!(std::sync::Arc::ptr_eq(
        &before.show.stage.patch,
        &after.show.stage.patch
    ));
    // Every per-pixel state is carried as is.
    assert!(after.state_plan.reset.is_empty());
}

#[test]
fn emitter_reorder_remaps_per_pixel_state() {
    let (mut compiler, mut doc, _cap, _dir) = setup("m1e-remap");
    let before = compiler.compile(&doc, 60.0).unwrap();
    let pixel_states = before
        .state_plan
        .keys
        .iter()
        .filter(|k| k.slot == SLOT_PIXELS)
        .count();
    assert!(pixel_states > 0, "the demo has a per-pixel state (sparkle)");
    let mut order: Vec<EmitterId> = lux_stage::effective_emitter_order(&doc.stage);
    order.reverse();
    doc.stage.emitter_order = order.into_iter().collect();
    let after = compiler.compile(&doc, 60.0).unwrap();
    assert_ne!(
        after.show.stage.table().topo_version,
        before.show.stage.table().topo_version
    );
    let remap = after
        .pixel_remap
        .as_ref()
        .expect("a topology change remaps");
    assert_eq!(remap.jobs.len(), pixel_states);
    assert_eq!(remap.remap.kept, after.show.stage.table().len);
    for job in &remap.jobs {
        // The job's target is a fresh buffer (not a carry of misplaced rows).
        assert!(after.state_plan.reset.contains(&job.new));
        assert!(!after.state_plan.carry.iter().any(|&(_, n)| n == job.new));
        assert!(after.new_states[job.new as usize].is_some());
    }
}

#[test]
fn hiding_nodes_remaps_the_remaining_pixels() {
    let (mut compiler, mut doc, _cap, _dir) = setup("m1e-hide");
    let before = compiler.compile(&doc, 60.0).unwrap();
    let n = before.show.stage.table().len;
    let id = *doc.stage.props.keys().next().unwrap();
    doc.stage.props.get_mut(&id).unwrap().hidden_nodes =
        lux_model::doc::stage::NodeRangeSet(std::iter::once(0..4).collect());
    let after = compiler.compile(&doc, 60.0).unwrap();
    assert_eq!(after.show.stage.table().len, n - 4);
    let remap = after
        .pixel_remap
        .as_ref()
        .expect("a topology change remaps");
    assert_eq!(remap.remap.kept, n - 4);
    assert!(!remap.jobs.is_empty());
    for job in &remap.jobs {
        assert_eq!(job.old_len, n * job.elems);
    }
}

/// With the job's dirt, a geometry-only edit becomes a geometry swap: same epoch, same
/// programs, param table and output plan (`Arc`s shared), nothing for Render to carry.
#[test]
fn geometry_dirt_produces_a_geometry_swap() {
    use lux_model::dirty::{DirtyClass, DirtySet};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let (mut compiler, mut doc, _cap, _dir) = setup("m1e-geom-swap");
    let before = compiler.compile(&doc, 60.0).unwrap();
    let id = *doc.stage.props.keys().next().unwrap();
    doc.stage.props.get_mut(&id).unwrap().transform.translation[1] += 0.5;
    let mut dirty = DirtySet::new();
    dirty.classes = DirtyClass::STAGE;
    dirty.props.insert(id);
    dirty.stage.geometry.insert(EmitterId::Prop(id));
    let cancel = AtomicBool::new(false);
    let after = compiler
        .compile_dirty(&doc, 60.0, None, Some(&dirty), &cancel)
        .unwrap();
    assert!(after.geometry_only);
    assert_eq!(after.show.epoch, before.show.epoch, "same epoch");
    assert!(Arc::ptr_eq(
        &after.show.output_plan,
        &before.show.output_plan
    ));
    assert!(Arc::ptr_eq(&after.show.params, &before.show.params));
    assert!(Arc::ptr_eq(&after.show.graphs, &before.show.graphs));
    assert!(after.runtimes.is_empty() && after.new_states.is_empty());
    assert_ne!(
        after.show.stage.table().geom_version,
        before.show.stage.table().geom_version
    );
    // The next full compile still advances the epoch.
    let full = compiler.compile(&doc, 60.0).unwrap();
    assert!(!full.geometry_only);
    assert!(full.show.epoch > before.show.epoch);

    // A topology edit never takes the geometry path, even with geometry dirt.
    doc.stage.props.get_mut(&id).unwrap().hidden_nodes =
        lux_model::doc::stage::NodeRangeSet(std::iter::once(0..2).collect());
    let topo = compiler
        .compile_dirty(&doc, 60.0, None, Some(&dirty), &cancel)
        .unwrap();
    assert!(!topo.geometry_only);
    assert!(topo.pixel_remap.is_some());
}

/// End to end on the CPU state path the Render thread runs at swap: per-pixel state written
/// under the old topology is, after an emitter reorder plus hidden nodes, found under the same
/// `(emitter, wire node)` identity in the new buffers (03 §9.4, E14). Pixels without a source
/// keep the fresh buffer's initial value.
#[test]
fn per_pixel_state_rows_follow_their_identity_through_install_and_gather() {
    use std::collections::HashMap;
    use std::mem;

    use lux_graph::state::StateObj;
    use lux_render::StateStore;
    use lux_stage::PixelTable;

    fn identities(t: &PixelTable) -> Vec<(EmitterId, u32)> {
        t.identity
            .iter()
            .map(|id| (t.emitter_ids[id.emitter as usize], id.wire))
            .collect()
    }

    let (mut compiler, mut doc, _cap, _dir) = setup("m1e-follow");
    // `prepare` already compiled once: start from an empty store, so nothing is carried.
    compiler.reset();
    let mut before = compiler.compile(&doc, 60.0).unwrap();
    let old_ids = identities(before.show.stage.table());
    let n0 = before.show.stage.table().len as usize;
    let mut store = StateStore::new();
    let fresh = mem::take(&mut before.new_states);
    let _ = store.install(&before.state_plan, fresh);
    before.applied = true;

    // Write a distinct value into every element of every per-pixel buffer.
    let pixel_slots: Vec<u32> = (0..before.state_plan.keys.len() as u32)
        .filter(|&i| before.state_plan.keys[i as usize].slot == SLOT_PIXELS)
        .collect();
    assert!(!pixel_slots.is_empty(), "the demo has a per-pixel state");
    for &i in &pixel_slots {
        let Some(StateObj::CpuBuf(b)) = store.get_mut(i) else {
            panic!("per-pixel state {i} is not a CPU buffer");
        };
        assert_eq!(b.len() % n0, 0);
        for (k, v) in b.iter_mut().enumerate() {
            *v = 1.0 + k as f32;
        }
    }

    // Topology edit: reverse the emitters and hide three nodes of the first prop.
    let mut order: Vec<EmitterId> = lux_stage::effective_emitter_order(&doc.stage);
    order.reverse();
    doc.stage.emitter_order = order.into_iter().collect();
    let first = *doc.stage.props.keys().next().unwrap();
    doc.stage.props.get_mut(&first).unwrap().hidden_nodes =
        lux_model::doc::stage::NodeRangeSet(std::iter::once(1..4).collect());
    let mut after = compiler.compile(&doc, 60.0).unwrap();
    let new_ids = identities(after.show.stage.table());
    let n1 = new_ids.len();
    assert_eq!(n1, n0 - 3);
    let old_of: HashMap<(EmitterId, u32), usize> =
        old_ids.iter().enumerate().map(|(p, id)| (*id, p)).collect();

    // What Render does in `apply_swap`.
    let fresh = mem::take(&mut after.new_states);
    let leftovers = store.install(&after.state_plan, fresh);
    let remap = after.pixel_remap.clone().expect("a topology change remaps");
    lux_engine::remap::run_jobs(&remap, &leftovers, &mut store);
    after.applied = true;

    assert!(!remap.jobs.is_empty());
    for job in &remap.jobs {
        let elems = job.elems as usize;
        let Some(StateObj::CpuBuf(b)) = store.get_mut(job.new) else {
            panic!("job target {} is not a CPU buffer", job.new);
        };
        assert_eq!(b.len(), n1 * elems);
        for (q, id) in new_ids.iter().enumerate() {
            let p = old_of[id];
            for e in 0..elems {
                assert_eq!(
                    b[q * elems + e],
                    1.0 + (p * elems + e) as f32,
                    "pixel {q} ({id:?}) element {e} did not follow its identity"
                );
            }
        }
    }
    drop(leftovers);
}

/// 03 §17.2 step 5: a node's `buffer_style_override` reaches the stage compile as a
/// `StageRequests` buffer request and its per-emitter set is published with the show.
#[test]
fn buffer_style_override_requests_an_extra_buffer_set() {
    use lux_engine::compile::{BUFFER_STYLE_OVERRIDE, stage_requests};
    use lux_model::doc::graph::{ParamKey, ParamValue};
    use lux_stage::buffer::BufferTarget;
    use lux_stage::doc::{BufferBase, BufferStyle};

    let (mut compiler, mut doc, _cap, _dir) = setup("m1e-requests");
    assert!(stage_requests(&doc).is_empty(), "the demo asks for nothing");
    let before = compiler.compile(&doc, 60.0).unwrap();
    assert!(before.show.stage.buffers.requested.is_empty());

    let style = BufferStyle {
        base: BufferBase::Single,
        ..BufferStyle::default()
    };
    let gid = *doc.graphs.keys().next().unwrap();
    let graph = std::sync::Arc::make_mut(doc.graphs.get_mut(&gid).unwrap());
    let node = graph.nodes.values_mut().next().unwrap();
    node.params.insert(
        ParamKey(BUFFER_STYLE_OVERRIDE.into()),
        ParamValue(serde_json::to_value(style).unwrap()),
    );
    let requests = stage_requests(&doc);
    assert_eq!(requests.buffers.len(), 1);

    let after = compiler.compile(&doc, 60.0).unwrap();
    let stage = &after.show.stage;
    let set = stage
        .buffers
        .requested(&requests.buffers[0])
        .expect("the request is answered");
    assert_eq!(set.sets.len(), stage.table().emitter_ids.len());
    for (target, cols) in &set.sets {
        let BufferTarget::Emitter(e) = target else {
            panic!("per-emitter targets only")
        };
        let i = stage
            .table()
            .emitter_ids
            .iter()
            .position(|x| x == e)
            .unwrap();
        // `Single`: one row, one cell per wire node.
        assert_eq!(cols.h, 1);
        assert_eq!(cols.pixels.len(), stage.table().emitters[i].len as usize);
    }
    // The default set is unchanged by the request.
    assert_eq!(before.show.stage.buffers.by_target, stage.buffers.by_target);
}

/// A count-changing topology edit changes the per-pixel signature, so the state plan pairs the
/// old and new buffers both as a migration (02 §8.5, identity prefix copy) and as a remap job.
/// The remap job wins: showing hidden nodes again gathers the surviving rows into place and
/// leaves the rows of the re-shown pixels (no source) at the initial value, rather than a
/// prefix copy of misplaced rows.
#[test]
fn growing_topology_remaps_instead_of_migrating_per_pixel_state() {
    use std::mem;

    use lux_graph::state::StateObj;
    use lux_render::StateStore;

    let (mut compiler, mut doc, _cap, _dir) = setup("m1e-grow");
    let first = *doc.stage.props.keys().next().unwrap();
    doc.stage.props.get_mut(&first).unwrap().hidden_nodes =
        lux_model::doc::stage::NodeRangeSet(std::iter::once(0..4).collect());
    compiler.reset();
    let mut before = compiler.compile(&doc, 60.0).unwrap();
    let n0 = before.show.stage.table().len as usize;
    let mut store = StateStore::new();
    let fresh = mem::take(&mut before.new_states);
    let _ = store.install(&before.state_plan, fresh);
    before.applied = true;
    for i in 0..before.state_plan.keys.len() as u32 {
        if before.state_plan.keys[i as usize].slot != SLOT_PIXELS {
            continue;
        }
        let Some(StateObj::CpuBuf(b)) = store.get_mut(i) else {
            panic!("per-pixel state {i} is not a CPU buffer");
        };
        b.fill(7.0);
    }

    doc.stage.props.get_mut(&first).unwrap().hidden_nodes = Default::default();
    let mut after = compiler.compile(&doc, 60.0).unwrap();
    let n1 = after.show.stage.table().len as usize;
    assert_eq!(n1, n0 + 4);
    let remap = after.pixel_remap.clone().expect("a topology change remaps");
    assert!(!remap.jobs.is_empty());
    for job in &remap.jobs {
        assert!(
            !after.state_plan.migrate.iter().any(|&(_, n)| n == job.new),
            "remapped state {} is not also migrated",
            job.new
        );
        assert!(!after.migrations.iter().any(|&(_, n)| n == job.new));
    }

    let fresh = mem::take(&mut after.new_states);
    let leftovers = store.install(&after.state_plan, fresh);
    lux_engine::remap::run_jobs(&remap, &leftovers, &mut store);
    after.applied = true;
    for job in &remap.jobs {
        let elems = job.elems as usize;
        let Some(StateObj::CpuBuf(b)) = store.get_mut(job.new) else {
            panic!("job target {} is not a CPU buffer", job.new);
        };
        for (q, &src) in remap.remap.new_to_old.iter().enumerate() {
            let want = if src == lux_stage::NO_SOURCE {
                0.0
            } else {
                7.0
            };
            for e in 0..elems {
                assert_eq!(b[q * elems + e], want, "pixel {q} element {e}");
            }
        }
    }
    drop(leftovers);
}
