//! Compile & swap (01 §7): the latest-wins scheduler, the Compiler thread, install swaps,
//! grace-pool revive and the Graveyard, with the Render tick measured allocation-free across
//! structural edits and epoch swaps.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use common::{Capture, TempDir, demo_project};
use lux_core::rt::{RtGuardAlloc, RtSection};
use lux_core::time::{DocRev, Epoch};
use lux_engine::EngineOptions;
use lux_engine::compile::{CompileError, ShowCompiler};
use lux_engine::compiler::{
    CompileConfig, CompileOutcome, CompileReason, CompileScheduler, CompilerThread, Graveyard,
    Tomb, run_job,
};
use lux_engine::{CompiledShow, Offline, Prepared, ShowSwap, prepare};
use lux_graph::StateObj;
use lux_graph::registry::NodeRegistry;
use lux_ic::IcDb;
use lux_model::{DirtyClass, DirtySet, Document};
use lux_output::OutputRtPackage;

#[global_allocator]
static GLOBAL: RtGuardAlloc = RtGuardAlloc::system();

fn prepared(project: &Path) -> Prepared {
    let opts = EngineOptions::new(project);
    let p = prepare(&opts).unwrap();
    assert_eq!(p.counts().0, 0, "project has errors");
    p
}

/// Takes the compiler (with its published-epoch mirror) and the document out of `p`.
fn split(p: &mut Prepared) -> (ShowCompiler, Document) {
    let spare = ShowCompiler::new(NodeRegistry::builtin(), IcDb::builtin().unwrap());
    (
        std::mem::replace(&mut p.compiler, spare),
        p.document.clone(),
    )
}

fn graph_dirt() -> DirtySet {
    let mut d = DirtySet::new();
    d.classes |= DirtyClass::GRAPH;
    d
}

fn ok_outcome(
    compiler: &mut ShowCompiler,
    sched: &mut CompileScheduler,
    doc: &Document,
    now: Instant,
) -> CompileOutcome {
    let job = sched.poll(doc, 60.0, now).expect("job");
    run_job(compiler, job)
}

#[test]
fn value_only_dirt_never_schedules_a_compile() {
    let mut sched = CompileScheduler::new(CompileConfig::default(), Epoch(2));
    let mut d = DirtySet::new();
    d.classes |= DirtyClass::VALUE_ONLY;
    d.value_updates.push((
        lux_model::ParamPath::new("/master/intensity").unwrap(),
        serde_json::json!(0.5),
    ));
    let now = Instant::now();
    sched.note_dirty(&d, false, now);
    assert!(!sched.has_work());
    assert!(sched.next_deadline().is_none());
}

#[test]
fn scheduler_latest_wins_and_gesture_debounce_on_a_virtual_clock() {
    let cap = Capture::start();
    let dir = TempDir::new("cs-sched");
    let mut p = prepared(&demo_project(dir.path(), cap.ports));
    let (mut compiler, mut doc) = split(&mut p);
    let cfg = CompileConfig::default();
    let mut sched = CompileScheduler::new(cfg.clone(), Epoch(2));
    let t0 = Instant::now();

    // First gesture edit starts at once.
    sched.note_dirty(&graph_dirt(), true, t0);
    assert_eq!(sched.next_deadline(), Some(t0));
    let job = sched.poll(&doc, 60.0, t0).expect("first job");
    assert_eq!(job.epoch, Epoch(2));
    assert!(sched.poll(&doc, 60.0, t0).is_none(), "one job in flight");

    // Edits while in flight accumulate; only the newest snapshot is compiled next.
    for i in 1..=10u64 {
        doc.rev = DocRev(i);
        let mut d = DirtySet::new();
        d.classes |= if i % 2 == 0 {
            DirtyClass::MIXER
        } else {
            DirtyClass::STAGE
        };
        sched.note_dirty(&d, true, t0 + Duration::from_millis(i));
    }
    let out = run_job(&mut compiler, job);
    assert!(sched.on_outcome(&out), "success is installed");
    assert_eq!(out.result.as_ref().unwrap().show.epoch, Epoch(2));

    // Debounce: the next start is spaced 33 ms after the previous one.
    let t10 = t0 + Duration::from_millis(10);
    assert!(sched.poll(&doc, 60.0, t10).is_none(), "debounced");
    assert_eq!(sched.next_deadline(), Some(t0 + cfg.gesture_debounce));
    let job = sched
        .poll(&doc, 60.0, t0 + cfg.gesture_debounce)
        .expect("after debounce");
    assert_eq!(job.rev, DocRev(10), "latest snapshot wins");
    assert!(
        job.dirty
            .classes
            .contains(DirtyClass::MIXER | DirtyClass::STAGE)
    );
    assert_eq!(job.epoch, Epoch(3));
    let out = run_job(&mut compiler, job);
    assert!(sched.on_outcome(&out));
    assert!(!sched.has_work());

    // Once the gesture has ended there is no debounce.
    let t1 = t0 + Duration::from_millis(200);
    sched.note_dirty(&graph_dirt(), false, t1);
    let _ = ok_outcome(
        &mut compiler,
        &mut sched,
        &doc,
        t1 + Duration::from_millis(1),
    );
}

#[test]
fn scheduler_warns_cancels_retries_full_then_gives_up() {
    let cap = Capture::start();
    let dir = TempDir::new("cs-fail");
    let mut p = prepared(&demo_project(dir.path(), cap.ports));
    let (mut compiler, doc) = split(&mut p);
    let cfg = CompileConfig::default();
    let mut sched = CompileScheduler::new(cfg.clone(), Epoch(2));
    let t0 = Instant::now();
    sched.note_dirty(&graph_dirt(), false, t0);
    let job = sched.poll(&doc, 60.0, t0).unwrap();
    assert!(!sched.tick(t0 + Duration::from_millis(100)));
    assert!(sched.tick(t0 + cfg.warn_after), "compiling badge");
    assert_eq!(sched.next_deadline(), Some(t0 + cfg.cancel_after));
    assert!(sched.tick(t0 + cfg.cancel_after));
    assert!(
        job.cancel.load(Ordering::Relaxed),
        "cooperative cancel requested"
    );
    let out = run_job(&mut compiler, job);
    assert!(out.cancelled);
    assert!(matches!(out.result, Err(CompileError::Cancelled)));
    assert!(!sched.on_outcome(&out));

    // Retry once as a full compile; a second failure marks the document uncompilable.
    let t1 = t0 + cfg.cancel_after;
    let retry = sched.poll(&doc, 60.0, t1).expect("retry");
    assert_eq!(retry.reason, CompileReason::Full);
    assert!(
        retry.dirty.classes.contains(DirtyClass::GRAPH),
        "dirt re-merged"
    );
    let failed = CompileOutcome {
        id: retry.id,
        rev: retry.rev,
        result: Err(CompileError::Panicked("test".into())),
        duration: Duration::ZERO,
        cancelled: false,
    };
    assert!(!sched.on_outcome(&failed));
    assert!(sched.is_uncompilable());
    assert!(sched.poll(&doc, 60.0, t1).is_none());

    // New dirt clears the mark.
    sched.note_dirty(&graph_dirt(), false, t1);
    assert!(!sched.is_uncompilable());
    let out = ok_outcome(&mut compiler, &mut sched, &doc, t1);
    assert!(sched.on_outcome(&out));
}

#[test]
fn reset_compile_carries_nothing_and_epochs_stay_monotone() {
    let cap = Capture::start();
    let dir = TempDir::new("cs-reset");
    let mut p = prepared(&demo_project(dir.path(), cap.ports));
    let (mut compiler, doc) = split(&mut p);
    let first = p.show().epoch;
    let normal = compiler.compile(&doc, 60.0).unwrap();
    assert!(normal.show.epoch > first);
    assert!(
        !normal.slot_carry.is_empty(),
        "same document carries every slot"
    );
    let mut sched = CompileScheduler::new(CompileConfig::default(), Epoch(1));
    let now = Instant::now();
    sched.request(CompileReason::Reset, now);
    let out = ok_outcome(&mut compiler, &mut sched, &doc, now);
    let swap = out.result.unwrap();
    assert!(
        swap.show.epoch > normal.show.epoch,
        "requested epoch raised"
    );
    assert!(swap.slot_carry.is_empty());
    assert!(swap.state_plan.carry.is_empty());
    assert!(swap.prev_state_keys.is_empty());
}

/// The applied-swap leftovers of a removed track are parked and revived by an undo.
#[test]
fn grace_pool_revives_state_of_an_undone_removal() {
    let cap = Capture::start();
    let dir = TempDir::new("cs-grace");
    let p = prepared(&demo_project(dir.path(), cap.ports));
    let doc1 = p.document.clone();
    // A fresh compiler: the first compile builds every state object.
    let mut compiler = ShowCompiler::new(NodeRegistry::builtin(), IcDb::builtin().unwrap());
    let (graveyard, handle) = Graveyard::spawn().unwrap();
    compiler.set_graveyard(graveyard.clone());

    let mut swap1 = compiler.compile(&doc1, 60.0).unwrap();
    let keys = swap1.state_plan.keys.clone();
    assert!(!keys.is_empty(), "demo project has node state");
    assert!(swap1.new_states.iter().all(Option::is_some));

    // Remove every track's clip: all state becomes leftover.
    let mut doc2 = doc1.clone();
    for (id, t) in &doc1.mixer.tracks {
        let mut t = t.clone();
        t.fixed_clip = None;
        doc2.mixer.tracks.insert(*id, t);
    }
    let mut swap2 = compiler.compile(&doc2, 60.0).unwrap();
    assert!(swap2.state_plan.keys.is_empty());
    assert_eq!(&*swap2.prev_state_keys, &*keys);

    // Simulate Render applying swap2: the box comes back holding the old store's objects.
    let objects = std::mem::take(&mut swap2.new_states);
    let old = std::mem::take(&mut swap1.new_states);
    let ids: Vec<usize> = old.iter().map(|o| identity(o.as_ref())).collect();
    drop(objects);
    swap2.new_states = old;
    swap2.applied = true;
    graveyard.bury(Tomb::Swap(Box::new(swap2)));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !keys.iter().all(|k| graveyard.is_parked(k)) {
        assert!(Instant::now() < deadline, "state was not parked");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(graveyard.grace_bytes() > 0);

    // Undo: the same keys come back and receive the parked objects.
    let swap3 = compiler.compile(&doc1, 60.0).unwrap();
    assert_eq!(&*swap3.state_plan.keys, &*keys);
    let revived: Vec<usize> = swap3
        .new_states
        .iter()
        .map(|o| identity(o.as_ref()))
        .collect();
    assert_eq!(revived, ids, "parked objects were revived");
    assert_eq!(
        graveyard.stats().revived.load(Ordering::Relaxed),
        keys.len() as u64
    );
    assert_eq!(graveyard.grace_bytes(), 0);
    drop((compiler, swap1, swap3, graveyard, p));
    handle.join().unwrap();
}

fn identity(o: Option<&StateObj>) -> usize {
    match o {
        Some(StateObj::CpuBuf(b)) => b.as_ptr() as usize,
        Some(StateObj::Custom(b)) => std::ptr::from_ref(&**b).cast::<()>() as usize,
        _ => 0,
    }
}

/// 1000 rapid structural edits through the scheduler and the Compiler thread while Render
/// ticks every iteration: far fewer compiles than edits, the final revision is installed,
/// every tick runs (no dropped frames) and the measured ticks — including the epoch swaps —
/// allocate nothing.
#[test]
fn edit_storm_is_latest_wins_and_allocation_free() {
    assert!(lux_core::rt::alloc::guard_is_installed());
    let cap = Capture::start();
    let dir = TempDir::new("cs-storm");
    let mut p = prepared(&demo_project(dir.path(), cap.ports));
    let (compiler, mut doc) = split(&mut p);
    let (graveyard, gy_handle) = Graveyard::spawn().unwrap();
    let thread = CompilerThread::spawn(compiler, graveyard.clone()).unwrap();
    let start_epoch = p.show().epoch.next();
    let (mut off, _reader) = Offline::new(p, 2).unwrap();
    for _ in 0..8 {
        off.step();
    }

    let mut sched = CompileScheduler::new(CompileConfig::default(), start_epoch);
    let mut queued: VecDeque<ShowSwap> = VecDeque::new();
    let mut jobs = 0u64;
    let mut installed: Option<(DocRev, Epoch)> = None;
    let mut retained: Vec<Arc<CompiledShow>> = Vec::new();
    let mut violations = 0u64;
    let mut ticks = 0u64;
    let t0 = Instant::now();
    let mut i = 0u64;
    let edits = 1000u64;
    loop {
        // Virtual clock: 1 ms per iteration.
        let now = t0 + Duration::from_millis(i);
        if i < edits {
            doc.rev = DocRev(i + 1);
            sched.note_dirty(&graph_dirt(), true, now);
        }
        if let Some(job) = sched.poll(&doc, 60.0, now) {
            thread.jobs().try_send(job).expect("C20 has room");
            jobs += 1;
        }
        while let Ok(out) = thread.outcomes().try_recv() {
            let rev = out.rev;
            if sched.on_outcome(&out) {
                let swap = *out.result.unwrap();
                installed = Some((rev, swap.show.epoch));
                // Control keeps superseded shows alive until Render and Output have moved
                // past them (01 S3: frame-bus buffers still reference their output plans).
                retained.push(Arc::clone(&swap.show));
                queued.push_back(swap);
            }
        }
        while let Some(swap) = queued.pop_front() {
            if let Err(e) = off.send_swap(swap) {
                panic!("swap ring full: {e}");
            }
        }
        let section = RtSection::enter();
        off.tick();
        violations += section.violations();
        drop(section);
        ticks += 1;
        off.housekeeping();
        i += 1;
        if i >= edits && !sched.has_work() && queued.is_empty() {
            break;
        }
        if i > edits {
            // Let the Compiler thread finish the tail without spinning hot.
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(i < edits + 100_000, "storm did not settle");
    }
    off.step();
    let (rev, epoch) = installed.expect("something installed");
    assert_eq!(rev, DocRev(edits), "the final revision is installed");
    assert_eq!(off.acked_epoch(), epoch);
    assert!(
        jobs >= 2 && jobs < edits / 2,
        "latest-wins coalesced {jobs} jobs"
    );
    assert_eq!(violations, 0, "RT allocations during the storm");
    let c = off.counters();
    assert_eq!(c.ticks, ticks + 9, "every frame rendered");
    assert_eq!(c.events_discarded, 0);
    assert_eq!(c.leaked_retirements, 0);
    assert_eq!(off.node_faults(), 0);
    thread.shutdown();
    drop(graveyard);
    drop(off);
    drop(retained);
    gy_handle.join().unwrap();
}

/// C30: retired output packages handed to the Graveyard are dropped on its thread.
#[test]
fn graveyard_drains_retired_output_packages() {
    let cap = Capture::start();
    let dir = TempDir::new("cs-c30");
    let p = prepared(&demo_project(dir.path(), cap.ports));
    let (graveyard, handle) = Graveyard::spawn().unwrap();
    let (mut tx, rx) = rtrb::RingBuffer::<Box<OutputRtPackage>>::new(4);
    graveyard.watch_output_ring(rx).unwrap();
    for _ in 0..3 {
        let pkg = OutputRtPackage::build(Arc::clone(&p.show().output_plan));
        tx.push(Box::new(pkg)).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while graveyard.stats().output_packages.load(Ordering::Relaxed) < 3 {
        assert!(Instant::now() < deadline, "packages were not drained");
        std::thread::sleep(Duration::from_millis(2));
    }
    drop(tx);
    drop(graveyard);
    handle.join().unwrap();
}

/// Fresh-state panic recovery (02 §8.6): a forced node's state is rebuilt, the rest carried.
#[test]
fn forced_fresh_state_is_rebuilt_and_the_rest_carried() {
    let cap = Capture::start();
    let dir = TempDir::new("cs-fresh");
    let mut p = prepared(&demo_project(dir.path(), cap.ports));
    let (mut compiler, doc) = split(&mut p);
    let first = compiler.compile(&doc, 60.0).unwrap();
    let keys = first.state_plan.keys.clone();
    let Some(victim) = keys.first().copied() else {
        // No stateful node in the demo: nothing to recover.
        return;
    };
    compiler.force_fresh(victim.instance, victim.node);
    let second = compiler.compile(&doc, 60.0).unwrap();
    let fresh: Vec<_> = second
        .state_plan
        .reset
        .iter()
        .map(|&i| second.state_plan.keys[i as usize])
        .collect();
    assert!(
        fresh
            .iter()
            .all(|k| k.instance == victim.instance && k.node == victim.node),
        "only the forced node is rebuilt: {fresh:?}"
    );
    assert!(fresh.contains(&victim));
    assert_eq!(second.state_plan.carry.len(), keys.len() - fresh.len());
    assert!(second.migrations.is_empty());
    // The request is consumed: the next compile carries everything again.
    let third = compiler.compile(&doc, 60.0).unwrap();
    assert!(third.state_plan.reset.is_empty());
}
