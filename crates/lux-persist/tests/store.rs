//! ProjectStore integration tests (06 §25: save/load round trips, torn saves, zip containers,
//! autosave recovery, locking, assets, project tools).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use lux_commands::Origin;
use lux_core::{DocRev, IdGen};
use lux_model::Document;
use lux_model::doc::asset::AssetKind;
use lux_persist::journal::{JournalHeader, JournalLine, JournalUndoTag, JournalWriter};
use lux_persist::layout::{self, autosave};
use lux_persist::{
    LoadError, MigrationRegistry, OpenOpts, ProjectDigest, ProjectLocation, ProjectStore,
    SaveError, SaveFormat, SaveOpts, StoreConfig, VerifyMode, check_project, fmt_project, recovery,
};
use proptest::prelude::*;

fn store(tmp: &Path) -> ProjectStore {
    ProjectStore::with_config(
        MigrationRegistry::builtin(),
        StoreConfig {
            data_dir: tmp.join("data"),
            cache_dir: tmp.join("cache"),
            ..StoreConfig::default()
        },
    )
}

fn example_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/first-light")
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dest = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_tree(&e.path(), &dest);
        } else {
            fs::copy(e.path(), dest).unwrap();
        }
    }
}

/// Every versioned file (relative path → bytes), excluding the reserved directories.
fn versioned_files(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for e in fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let rel = e
                .path()
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if [".autosave", ".backup", ".cache", ".user"]
                .iter()
                .any(|r| rel == *r)
            {
                continue;
            }
            if e.file_type().unwrap().is_dir() {
                walk(root, &e.path(), out);
            } else {
                out.push((rel, fs::read(e.path()).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

fn has_code(diags: &[lux_core::Diagnostic], code: &str) -> bool {
    diags.iter().any(|d| d.code == code)
}

#[test]
fn create_open_save_unchanged_writes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let st = store(tmp.path());
    let path = tmp.path().join("show.lux");
    let created = st.create(&path, "Show").unwrap();
    assert!(path.join(layout::GITIGNORE).is_file());
    assert!(path.join(layout::GITATTRIBUTES).is_file());
    assert!(
        created.report.diagnostics.is_empty(),
        "{:?}",
        created.report.diagnostics
    );
    let report = st
        .save(
            &created.doc,
            &created.location,
            &created.digest,
            &SaveOpts::default(),
        )
        .unwrap();
    assert_eq!(report.files_written, 0);
    assert_eq!(report.files_deleted, 0);
    assert!(!path.join(layout::SAVING_MARKER).exists());
}

#[test]
fn first_light_upgrades_losslessly() {
    let tmp = tempfile::tempdir().unwrap();
    let st = store(tmp.path());
    let path = tmp.path().join("first-light.lux");
    copy_tree(&example_dir(), &path);
    let loaded = st.open(&path, &OpenOpts::default()).unwrap();
    assert!(
        !loaded
            .report
            .diagnostics
            .iter()
            .any(|d| matches!(d.severity, lux_core::Severity::Error)),
        "{:?}",
        loaded.report.diagnostics
    );
    // The M0 reference loader and ProjectStore agree on the document.
    let m0 = lux_model::load_project(&path).unwrap();
    assert_eq!(m0.document.stage, loaded.doc.stage);
    assert_eq!(m0.document.graphs, loaded.doc.graphs);
    assert_eq!(m0.document.mixer, loaded.doc.mixer);
    assert_eq!(m0.document.project.id, loaded.doc.project.id);

    // Save (canonicalizes), reopen: same document; a second save writes nothing.
    let first = st
        .save(
            &loaded.doc,
            &loaded.location,
            &loaded.digest,
            &SaveOpts::default(),
        )
        .unwrap();
    let bytes_after_first = versioned_files(&path);
    drop(loaded);
    let again = st.open(&path, &OpenOpts::default()).unwrap();
    let second = st
        .save(
            &again.doc,
            &again.location,
            &again.digest,
            &SaveOpts::default(),
        )
        .unwrap();
    assert_eq!(
        second.files_written, 0,
        "first save wrote {}",
        first.files_written
    );
    assert_eq!(versioned_files(&path), bytes_after_first);
    let m0_again = lux_model::load_project(&path).unwrap();
    assert_eq!(m0_again.document.stage, again.doc.stage);
    assert_eq!(m0_again.document.graphs, again.doc.graphs);
    assert_eq!(m0_again.document.mixer, again.doc.mixer);
}

#[test]
fn edits_are_written_and_reloaded() {
    let tmp = tempfile::tempdir().unwrap();
    let st = store(tmp.path());
    let path = tmp.path().join("fl.lux");
    copy_tree(&example_dir(), &path);
    let loaded = st.open(&path, &OpenOpts::default()).unwrap();
    let base = st
        .save(
            &loaded.doc,
            &loaded.location,
            &loaded.digest,
            &SaveOpts::default(),
        )
        .unwrap();
    let mut doc = loaded.doc.clone();
    doc.project.name = "Renamed".into();
    doc.project.settings.bpm = 128.5;
    // Remove a graph: its file is deleted.
    let gid = *doc.graphs.keys().next().unwrap();
    doc.graphs.remove(&gid);
    let report = st
        .save(&doc, &loaded.location, &base.digest, &SaveOpts::default())
        .unwrap();
    assert_eq!(report.files_written, 1, "only project.json changes");
    assert_eq!(report.files_deleted, 1);
    assert!(!path.join(layout::graph_file(&gid.to_string())).exists());
    drop(loaded);
    let back = st.open(&path, &OpenOpts::default()).unwrap();
    assert_eq!(back.doc.project.name, "Renamed");
    assert_eq!(back.doc.project.settings.bpm, 128.5);
    assert!(!back.doc.graphs.contains_key(&gid));
}

#[test]
fn torn_save_is_detected() {
    let tmp = tempfile::tempdir().unwrap();
    let st = store(tmp.path());
    let path = tmp.path().join("t.lux");
    drop(st.create(&path, "T").unwrap());
    fs::write(
        path.join(layout::SAVING_MARKER),
        br#"{"schema":"luxgraph/saving@1.0.0","save_id":"x","started":"","files":[],"deletes":[]}"#,
    )
    .unwrap();
    fs::write(path.join("project.json.tmp-01ABC"), b"partial").unwrap();
    let loaded = st.open(&path, &OpenOpts::default()).unwrap();
    assert!(has_code(&loaded.report.diagnostics, "W0830"));
    assert!(
        !path.join("project.json.tmp-01ABC").exists(),
        "temp files are cleaned up"
    );
    // The next real save removes the marker.
    let mut doc = loaded.doc.clone();
    doc.project.name = "T2".into();
    st.save(&doc, &loaded.location, &loaded.digest, &SaveOpts::default())
        .unwrap();
    assert!(!path.join(layout::SAVING_MARKER).exists());
}

#[test]
fn unknown_and_later_files_are_preserved() {
    let tmp = tempfile::tempdir().unwrap();
    let st = store(tmp.path());
    let path = tmp.path().join("u.lux");
    drop(st.create(&path, "U").unwrap());
    fs::write(path.join("NOTES.md"), b"hello").unwrap();
    fs::create_dir_all(path.join("performance")).unwrap();
    fs::write(path.join("performance/scenes.json"), b"{}").unwrap();
    let loaded = st.open(&path, &OpenOpts::default()).unwrap();
    assert!(has_code(&loaded.report.diagnostics, "I0802"));
    assert!(has_code(&loaded.report.diagnostics, "I0803"));
    let mut doc = loaded.doc.clone();
    doc.project.name = "U2".into();
    st.save(&doc, &loaded.location, &loaded.digest, &SaveOpts::default())
        .unwrap();
    assert_eq!(fs::read(path.join("NOTES.md")).unwrap(), b"hello");
    assert_eq!(
        fs::read(path.join("performance/scenes.json")).unwrap(),
        b"{}"
    );
}

#[test]
fn corrupt_graph_is_quarantined_on_save() {
    let tmp = tempfile::tempdir().unwrap();
    let st = store(tmp.path());
    let path = tmp.path().join("q.lux");
    copy_tree(&example_dir(), &path);
    let graph = path.join("content/graphs/01JFG000000000000000GR0002.json");
    fs::write(&graph, b"{ not json").unwrap();
    let loaded = st.open(&path, &OpenOpts::default()).unwrap();
    assert!(has_code(&loaded.report.diagnostics, "E0807"));
    st.save(
        &loaded.doc,
        &loaded.location,
        &loaded.digest,
        &SaveOpts::default(),
    )
    .unwrap();
    assert!(!graph.exists());
    assert!(
        path.join(layout::QUARANTINE_DIR)
            .join("content/graphs/01JFG000000000000000GR0002.json")
            .is_file()
    );
}

#[test]
fn newer_app_and_newer_major_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let st = store(tmp.path());
    let path = tmp.path().join("n.lux");
    drop(st.create(&path, "N").unwrap());
    let pj = path.join(layout::PROJECT_JSON);
    let text = fs::read_to_string(&pj).unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
    v["app"]["min_version"] = "99.0.0".into();
    fs::write(&pj, serde_json::to_vec(&v).unwrap()).unwrap();
    let err = st.open(&path, &OpenOpts::default()).unwrap_err();
    assert_eq!(err.code(), Some("E0824"), "{err}");

    v["app"]["min_version"] = "0.1.0".into();
    v["schema"] = "luxgraph/project@2.0.0".into();
    fs::write(&pj, serde_json::to_vec(&v).unwrap()).unwrap();
    let err = st.open(&path, &OpenOpts::default()).unwrap_err();
    assert!(matches!(err, LoadError::NewerMajor { .. }), "{err}");
}

#[test]
fn non_finite_floats_fail_the_save() {
    let tmp = tempfile::tempdir().unwrap();
    let st = store(tmp.path());
    let path = tmp.path().join("nf.lux");
    let loaded = st.create(&path, "NF").unwrap();
    let before = versioned_files(&path);
    let mut doc = loaded.doc.clone();
    doc.project.settings.bpm = f64::NAN;
    let err = st
        .save(&doc, &loaded.location, &loaded.digest, &SaveOpts::default())
        .unwrap_err();
    let SaveError::Serialize { file, msg } = err else {
        panic!("expected Serialize, got {err:?}")
    };
    assert_eq!(file, layout::PROJECT_JSON);
    assert!(msg.starts_with("E0803"), "{msg}");
    assert_eq!(versioned_files(&path), before, "nothing was written");
}

#[test]
fn zip_round_trip_and_save_as() {
    let tmp = tempfile::tempdir().unwrap();
    let st = store(tmp.path());
    let src = tmp.path().join("fl.lux");
    copy_tree(&example_dir(), &src);
    let loaded = st.open(&src, &OpenOpts::default()).unwrap();
    let zip = tmp.path().join("fl-zip.lux");
    let (report, loc) = st
        .save_as(
            &loaded.doc,
            Some(&loaded.location),
            &zip,
            &SaveOpts {
                format: SaveFormat::Zip,
                ..SaveOpts::default()
            },
        )
        .unwrap();
    assert!(report.files_written > 0);
    assert!(zip.is_file());
    assert!(matches!(loc, ProjectLocation::Zip { .. }));
    let zbytes = fs::read(&zip).unwrap();
    st.close(&loc, &loc.autosave_dir()).unwrap();

    let opened = st.open(&zip, &OpenOpts::default()).unwrap();
    assert!(matches!(opened.location, ProjectLocation::Zip { .. }));
    assert_eq!(opened.doc.stage, loaded.doc.stage);
    assert_eq!(opened.doc.graphs, loaded.doc.graphs);
    assert_eq!(opened.doc.mixer, loaded.doc.mixer);
    // Unchanged save of a zip writes nothing; the container is untouched.
    let r = st
        .save(
            &opened.doc,
            &opened.location,
            &opened.digest,
            &SaveOpts::default(),
        )
        .unwrap();
    assert_eq!(r.files_written, 0);
    assert_eq!(fs::read(&zip).unwrap(), zbytes);
    // An edit repacks deterministically.
    let mut doc = opened.doc.clone();
    doc.project.name = "Zipped".into();
    st.save(&doc, &opened.location, &opened.digest, &SaveOpts::default())
        .unwrap();
    assert_ne!(fs::read(&zip).unwrap(), zbytes);
    st.close(&opened.location, &opened.autosave_dir).unwrap();
    drop(opened);
    let back = st.open(&zip, &OpenOpts::default()).unwrap();
    assert_eq!(back.doc.project.name, "Zipped");

    // Save-as to a directory from the zip.
    let dir = tmp.path().join("from-zip.lux");
    st.save_as(&back.doc, Some(&back.location), &dir, &SaveOpts::default())
        .unwrap();
    let reopened = st.open(&dir, &OpenOpts::default()).unwrap();
    assert_eq!(reopened.doc.project.name, "Zipped");

    // Save-as refuses to overwrite a non-project directory.
    let junk = tmp.path().join("junk");
    fs::create_dir_all(&junk).unwrap();
    fs::write(junk.join("x"), b"x").unwrap();
    let err = st
        .save_as(&back.doc, None, &junk, &SaveOpts::default())
        .unwrap_err();
    assert!(matches!(err, SaveError::TargetExists { .. }));

    // Zip save-as refuses to clobber an existing file that is not a LuxGraph zip project,
    // and leaves it untouched.
    let precious = tmp.path().join("notes.txt");
    fs::write(&precious, b"do not overwrite").unwrap();
    let zip_opts = SaveOpts {
        format: SaveFormat::Zip,
        ..SaveOpts::default()
    };
    let err = st
        .save_as(&back.doc, None, &precious, &zip_opts)
        .unwrap_err();
    assert!(matches!(err, SaveError::TargetExists { .. }));
    assert_eq!(fs::read(&precious).unwrap(), b"do not overwrite");
    // ...but overwriting an existing zip project is allowed.
    st.save_as(&back.doc, Some(&back.location), &zip, &zip_opts)
        .unwrap();
}

#[test]
fn lock_blocks_second_engine_and_force_takes_over() {
    let tmp = tempfile::tempdir().unwrap();
    let st = store(tmp.path());
    let path = tmp.path().join("l.lux");
    let first = st.create(&path, "L").unwrap();
    assert!(first.lock.is_some());
    // Simulate another live engine on this host: rewrite the holder with a foreign instance.
    let lock_file = path.join(layout::LOCK_FILE);
    let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&lock_file).unwrap()).unwrap();
    v["engine_instance_id"] = "someone-else".into();
    fs::write(&lock_file, serde_json::to_vec(&v).unwrap()).unwrap();

    let second = st.open(&path, &OpenOpts::default()).unwrap();
    assert!(second.read_only);
    assert!(second.lock.is_none());
    assert!(has_code(&second.report.diagnostics, "W0831"));
    let err = st
        .save(
            &second.doc,
            &second.location,
            &ProjectDigest::default(),
            &SaveOpts::default(),
        )
        .unwrap_err();
    assert_eq!(err, SaveError::ReadOnly);

    let forced = st
        .open(
            &path,
            &OpenOpts {
                force: true,
                ..OpenOpts::default()
            },
        )
        .unwrap();
    assert!(!forced.read_only);
    assert!(has_code(&forced.report.diagnostics, "W0832"));
    drop(first);
}

#[test]
fn assets_are_saved_verified_and_copied() {
    let tmp = tempfile::tempdir().unwrap();
    let st = store(tmp.path());
    let path = tmp.path().join("a.lux");
    let loaded = st.create(&path, "A").unwrap();
    let assets = st.asset_store(&loaded.location);
    let a = assets
        .import(&mut &b"pixels"[..], "logo.png", AssetKind::Image)
        .unwrap();
    let dup = assets
        .import(&mut &b"pixels"[..], "copy.png", AssetKind::Image)
        .unwrap();
    assert_eq!(a.sha256, dup.sha256, "dedupe by content");
    let mut doc = loaded.doc.clone();
    doc.assets.insert(a.id, a.clone());
    let saved = st
        .save(&doc, &loaded.location, &loaded.digest, &SaveOpts::default())
        .unwrap();
    assert_eq!(saved.files_written, 1, "assets/index.json");
    drop(loaded);

    let back = st.open(&path, &OpenOpts::default()).unwrap();
    assert_eq!(back.doc.assets.get(&a.id), Some(&a));
    assert!(!has_code(&back.report.diagnostics, "W0810"));
    assets.verify(&a, VerifyMode::Full).unwrap();

    // Save-as copies embedded blobs.
    let other = tmp.path().join("b.lux");
    st.save_as(
        &back.doc,
        Some(&back.location),
        &other,
        &SaveOpts::default(),
    )
    .unwrap();
    let b = st.open(&other, &OpenOpts::default()).unwrap();
    assert!(
        !has_code(&b.report.diagnostics, "W0810"),
        "{:?}",
        b.report.diagnostics
    );

    // A missing blob is reported, not fatal.
    let blob = lux_persist::FsAssetStore::new(&path).path_of(&a);
    lux_persist_test_remove(&blob);
    drop(back);
    let missing = st.open(&path, &OpenOpts::default()).unwrap();
    assert!(has_code(&missing.report.diagnostics, "W0810"));
}

/// Blobs are stored read-only; clear that before deleting (Windows).
fn lux_persist_test_remove(p: &Path) {
    let mut perm = fs::metadata(p).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(false);
    fs::set_permissions(p, perm).unwrap();
    fs::remove_file(p).unwrap();
}

fn line(rev: u64) -> JournalLine {
    JournalLine {
        rev: DocRev(rev),
        at: "2026-12-07T12:00:00.000Z".into(),
        origin: Origin::system(),
        undo: JournalUndoTag::Record,
        label: Some(format!("edit {rev}")),
        commands: Vec::new(),
        crc: String::new(),
    }
}

#[test]
fn crash_recovery_from_snapshot_and_journal() {
    let tmp = tempfile::tempdir().unwrap();
    let st = store(tmp.path());
    let path = tmp.path().join("r.lux");
    let loaded = st.create(&path, "R").unwrap();
    let dir = loaded.autosave_dir.clone();
    recovery::begin_session(&dir, Some(loaded.doc.project.id)).unwrap();
    let mut doc = loaded.doc.clone();
    doc.rev = DocRev(5);
    doc.project.name = "Unsaved edit".into();
    let snap = st.write_snapshot(&doc, &dir).unwrap();
    assert!(snap.ends_with(autosave::snapshot_dir_name(5)));
    let mut j = JournalWriter::create(
        &dir.join(autosave::journal_file_name(5)),
        &JournalHeader::new(doc.project.id, DocRev(5), "0.1.0"),
        0,
    )
    .unwrap();
    for rev in 6..=8 {
        j.append(&line(rev), Instant::now()).unwrap();
    }
    j.sync().unwrap();
    drop(j);
    // Crash: no clean marker, lock left behind by "us" (same instance → re-entrant).
    drop(loaded);

    let reopened = st.open(&path, &OpenOpts::default()).unwrap();
    let cand = reopened.recovery.clone().expect("recovery offered");
    assert_eq!(cand.snapshot_rev, DocRev(5));
    assert_eq!(cand.journal_lines, 3);
    assert_eq!(cand.last_rev, DocRev(8));
    let plan = st.load_recovery(&cand).unwrap();
    assert_eq!(plan.snapshot.project.name, "Unsaved edit");
    assert_eq!(plan.snapshot.rev, DocRev(5));
    let mut seen = Vec::new();
    let rep = plan.replay(|l| {
        seen.push(l.rev.0);
        Ok(())
    });
    assert_eq!(seen, vec![6, 7, 8]);
    assert_eq!(rep.last_rev, Some(DocRev(8)));
    assert!(rep.diagnostics.is_empty());

    // Saving the recovered document and closing cleanly: no candidate next time.
    let r = st
        .save(
            &plan.snapshot,
            &reopened.location,
            &reopened.digest,
            &SaveOpts::default(),
        )
        .unwrap();
    assert!(r.files_written >= 1);
    st.close(&reopened.location, &reopened.autosave_dir)
        .unwrap();
    drop(reopened);
    let clean = st.open(&path, &OpenOpts::default()).unwrap();
    assert!(clean.recovery.is_none(), "{:?}", clean.recovery);
}

#[test]
fn torn_journal_tail_stops_replay() {
    let tmp = tempfile::tempdir().unwrap();
    let st = store(tmp.path());
    let path = tmp.path().join("tj.lux");
    let loaded = st.create(&path, "TJ").unwrap();
    let dir = loaded.autosave_dir.clone();
    recovery::begin_session(&dir, Some(loaded.doc.project.id)).unwrap();
    let mut doc = loaded.doc.clone();
    doc.rev = DocRev(1);
    st.write_snapshot(&doc, &dir).unwrap();
    let jpath = dir.join(autosave::journal_file_name(1));
    let mut j = JournalWriter::create(
        &jpath,
        &JournalHeader::new(doc.project.id, DocRev(1), "0.1.0"),
        0,
    )
    .unwrap();
    j.append(&line(2), Instant::now()).unwrap();
    j.append(&line(3), Instant::now()).unwrap();
    j.sync().unwrap();
    drop(j);
    // Tear the last line.
    let bytes = fs::read(&jpath).unwrap();
    fs::write(&jpath, &bytes[..bytes.len() - 7]).unwrap();
    drop(loaded);
    let reopened = st.open(&path, &OpenOpts::default()).unwrap();
    let cand = reopened.recovery.clone().expect("candidate");
    let plan = st.load_recovery(&cand).unwrap();
    assert_eq!(plan.lines.len(), 1);
    let rep = plan.replay(|_| Ok(()));
    assert_eq!(rep.applied, 1);
    assert!(rep.diagnostics.iter().any(|d| d.code == "W0840"));
}

#[test]
fn untitled_autosaves_are_listed() {
    let tmp = tempfile::tempdir().unwrap();
    let st = store(tmp.path());
    let dir = st.new_untitled_autosave_dir().unwrap();
    let mut doc =
        lux_persist::template::blank("Untitled", &mut IdGen::new(), std::time::SystemTime::now());
    recovery::begin_session(&dir, Some(doc.project.id)).unwrap();
    doc.rev = DocRev(2);
    st.write_snapshot(&doc, &dir).unwrap();
    let cands = st.untitled_candidates();
    assert_eq!(cands.len(), 1);
    assert_eq!(cands[0].project_id, doc.project.id);
    let plan = st.load_recovery(&cands[0]).unwrap();
    assert_eq!(plan.snapshot.project.name, "Untitled");
    // A clean close hides it.
    recovery::write_clean_marker(&dir).unwrap();
    assert!(st.untitled_candidates().is_empty());
}

#[test]
fn snapshots_are_pruned_and_hard_linked() {
    let tmp = tempfile::tempdir().unwrap();
    let st = ProjectStore::with_config(
        MigrationRegistry::builtin(),
        StoreConfig {
            data_dir: tmp.path().join("data"),
            cache_dir: tmp.path().join("cache"),
            autosave_keep: 3,
            ..StoreConfig::default()
        },
    );
    let path = tmp.path().join("p.lux");
    copy_tree(&example_dir(), &path);
    let loaded = st.open(&path, &OpenOpts::default()).unwrap();
    let dir = loaded.autosave_dir.clone();
    let mut doc = loaded.doc.clone();
    for rev in 1..=5 {
        doc.rev = DocRev(rev);
        st.write_snapshot(&doc, &dir).unwrap();
    }
    let snaps = recovery::list_snapshots(&dir);
    assert_eq!(snaps.iter().map(|s| s.0).collect::<Vec<_>>(), vec![5, 4, 3]);
    // Every snapshot reads back to the same document.
    let back = st.read_snapshot(&snaps[0].1).unwrap();
    assert_eq!(back.stage, loaded.doc.stage);
    assert_eq!(back.rev, DocRev(5));
    // Corruption is detected.
    let f = snaps[1].1.join(layout::PROJECT_JSON);
    let mut perm = fs::metadata(&f).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(false);
    fs::set_permissions(&f, perm).unwrap();
    // Break the hard link first so other snapshots stay intact.
    let content = fs::read(&f).unwrap();
    fs::remove_file(&f).unwrap();
    let mut corrupted = content.clone();
    corrupted[10] ^= 1;
    fs::write(&f, corrupted).unwrap();
    assert!(matches!(
        st.read_snapshot(&snaps[1].1),
        Err(LoadError::Container { .. })
    ));
    assert!(st.read_snapshot(&snaps[0].1).is_ok());
}

#[test]
fn check_and_fmt() {
    let tmp = tempfile::tempdir().unwrap();
    let st = store(tmp.path());
    let path = tmp.path().join("c.lux");
    drop(st.create(&path, "C").unwrap());
    let clean = check_project(&st, &path).unwrap();
    assert!(clean.is_clean(), "{clean:?}");

    // Minify project.json: valid but not canonical.
    let pj = path.join(layout::PROJECT_JSON);
    let v: serde_json::Value = serde_json::from_slice(&fs::read(&pj).unwrap()).unwrap();
    fs::write(&pj, serde_json::to_vec(&v).unwrap()).unwrap();
    let before = fs::read(&pj).unwrap();
    let dirty = check_project(&st, &path).unwrap();
    assert_eq!(dirty.non_canonical, vec![layout::PROJECT_JSON.to_owned()]);
    assert_eq!(fs::read(&pj).unwrap(), before, "check writes nothing");

    let fmt = fmt_project(&st, &path).unwrap();
    assert_eq!(fmt.files_written, 1);
    assert!(check_project(&st, &path).unwrap().is_clean());
    assert_eq!(fmt_project(&st, &path).unwrap().files_written, 0);
}

prop_compose! {
    fn arb_setting()(k in "[a-z_]{1,8}", v in prop_oneof![
        any::<bool>().prop_map(serde_json::Value::from),
        any::<i64>().prop_map(serde_json::Value::from),
        (-1e12f64..1e12).prop_map(serde_json::Value::from),
        "[ -~]{0,12}".prop_map(serde_json::Value::from),
    ]) -> (String, serde_json::Value) { (k, v) }
}

fn mutate(
    base: &Document,
    name: &str,
    desc: &str,
    bpm: f64,
    hz: f32,
    extra: &[(String, serde_json::Value)],
    drop_graph: bool,
) -> Document {
    let mut doc = base.clone();
    doc.project.name = name.to_owned();
    doc.project.description = desc.to_owned();
    doc.project.settings.bpm = bpm;
    doc.project.settings.render_hz = hz;
    for (k, v) in extra {
        if k != "render_hz" && k != "bpm" {
            doc.project.settings.other.insert(k.clone(), v.clone());
        }
    }
    if drop_graph && let Some(g) = doc.graphs.keys().next().copied() {
        doc.graphs.remove(&g);
    }
    doc
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, .. ProptestConfig::default() })]

    /// P-C1 at project level: save → open → save is byte-identical and writes nothing.
    #[test]
    fn save_open_save_is_byte_identical(
        name in "\\PC{0,24}",
        desc in "\\PC{0,40}",
        bpm in 20.0f64..300.0,
        hz in 1.0f32..240.0,
        extra in proptest::collection::vec(arb_setting(), 0..4),
        drop_graph in any::<bool>(),
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let st = store(tmp.path());
        let path = tmp.path().join("p.lux");
        copy_tree(&example_dir(), &path);
        let loaded = st.open(&path, &OpenOpts::default()).unwrap();
        let doc = mutate(&loaded.doc, &name, &desc, bpm, hz, &extra, drop_graph);
        st.save(&doc, &loaded.location, &loaded.digest, &SaveOpts::default()).unwrap();
        let first = versioned_files(&path);
        drop(loaded);
        let again = st.open(&path, &OpenOpts::default()).unwrap();
        prop_assert_eq!(&again.doc.project.name, &doc.project.name);
        prop_assert_eq!(again.doc.project.settings.bpm, bpm);
        prop_assert_eq!(again.doc.project.settings.render_hz, hz);
        prop_assert_eq!(&again.doc.graphs, &doc.graphs);
        let r = st.save(&again.doc, &again.location, &again.digest, &SaveOpts::default()).unwrap();
        prop_assert_eq!(r.files_written, 0);
        prop_assert_eq!(versioned_files(&path), first);
        // The in-memory encoding agrees with the files on disk.
        let files = st.encode(&again.doc).unwrap();
        for (rel, bytes) in &files {
            prop_assert_eq!(&fs::read(path.join(rel)).unwrap(), bytes, "{}", rel);
        }
    }
}

#[test]
fn m1e_stage_organisation_round_trips() {
    fn id<T>(n: u128) -> lux_core::Id<T> {
        lux_core::Id::from_u128((1u128 << 80) | n)
    }
    use lux_model::doc::canvas::{Canvas, CanvasBounds, CanvasResolution};
    use lux_model::doc::stage::{EmitterId, SelectionExpr, Transform3};
    use lux_model::doc::stage_org::{
        Assembly, CameraSpec, Group, GroupBufferStyle, GroupMember, Scenery, SceneryKindSpec,
        SubProp, SubPropBuffer, SubPropNodes, View,
    };
    let tmp = tempfile::tempdir().unwrap();
    let st = store(tmp.path());
    let path = tmp.path().join("org.lux");
    copy_tree(&example_dir(), &path);
    let loaded = st.open(&path, &OpenOpts::default()).unwrap();
    let base = st
        .save(
            &loaded.doc,
            &loaded.location,
            &loaded.digest,
            &SaveOpts::default(),
        )
        .unwrap();
    let mut doc = loaded.doc.clone();
    let prop = *doc.stage.props.keys().next().unwrap();
    doc.stage.assemblies.insert(
        id(1),
        Assembly {
            id: id(1),
            name: "House".into(),
            parent: None,
            transform: Transform3::default(),
            locked: false,
        },
    );
    doc.stage.subprops.insert(
        id(2),
        SubProp {
            id: id(2),
            prop,
            name: "Left".into(),
            nodes: SubPropNodes::Ranges {
                nodes: lux_model::doc::stage::NodeRangeSet(std::iter::once(0..5).collect()),
            },
            buffer: SubPropBuffer::ParentCrop,
        },
    );
    doc.stage.groups.insert(
        id(3),
        Group {
            id: id(3),
            name: "All".into(),
            members: vec![
                GroupMember::Emitter {
                    id: EmitterId::Prop(prop),
                },
                GroupMember::SubProp { prop, sub: id(2) },
            ],
            buffer: GroupBufferStyle::HorizontalPerMember,
            tags: Default::default(),
        },
    );
    doc.stage.canvases.insert(
        id(4),
        Canvas {
            id: id(4),
            name: "Front".into(),
            members: SelectionExpr::Group(id(3)),
            projection: Default::default(),
            bounds: CanvasBounds::Fixed {
                min: [-1.0, 0.0],
                max: [1.0, 2.0],
            },
            resolution: CanvasResolution::Fixed { w: 64, h: 32 },
            aspect: Default::default(),
            filter: None,
            footprint: Default::default(),
            edge: Default::default(),
        },
    );
    doc.stage.canvas_order.push_back(id(4));
    doc.stage.scenery.insert(
        id(5),
        Scenery {
            id: id(5),
            name: "Wall".into(),
            kind: SceneryKindSpec::Box {
                size_m: [4.0, 3.0, 0.2],
                color: [0.4, 0.4, 0.4],
            },
            transform: Transform3::default(),
            parent: Some(id(1)),
            opacity: 0.5,
            locked: true,
        },
    );
    doc.stage.views.insert(
        id(6),
        View {
            id: id(6),
            name: "Street".into(),
            camera: CameraSpec {
                eye: [0.0, 1.7, 10.0],
                target: [0.0, 1.0, 0.0],
                up: [0.0, 1.0, 0.0],
                fov_deg: Some(45.0),
                ortho_half_height_m: 4.0,
            },
            hidden: vec![],
        },
    );
    st.save(&doc, &loaded.location, &base.digest, &SaveOpts::default())
        .unwrap();
    assert!(path.join(layout::CANVASES_JSON).exists());
    assert!(path.join(layout::SCENERY_JSON).exists());
    drop(loaded);
    let back = st.open(&path, &OpenOpts::default()).unwrap();
    assert_eq!(back.doc.stage, doc.stage);
}

/// M1c-C1 X4: project node presets are written to `project.json` only and reload intact (in
/// the canonical JSON key order, like every id-keyed map of the document), and a project
/// without presets writes no `node_presets` member.
#[test]
fn node_presets_are_saved_in_order() {
    let tmp = tempfile::tempdir().unwrap();
    let st = store(tmp.path());
    let path = tmp.path().join("presets.lux");
    copy_tree(&example_dir(), &path);
    let loaded = st.open(&path, &OpenOpts::default()).unwrap();
    let base = st
        .save(
            &loaded.doc,
            &loaded.location,
            &loaded.digest,
            &SaveOpts::default(),
        )
        .unwrap();
    let project_json = fs::read_to_string(path.join("project.json")).unwrap();
    assert!(!project_json.contains("node_presets"), "{project_json}");

    let mut doc = loaded.doc.clone();
    for (id, name) in [
        ("01JD8V7Q9H2N4K6M8P0R2T4V6Z", "Zeta"),
        ("01JD8V7Q9H2N4K6M8P0R2T4V6A", "Alpha"),
    ] {
        let preset: lux_model::doc::preset::NodePreset =
            serde_json::from_value(serde_json::json!({
                "id": id, "ty": "lux.gen.solid@1", "name": name,
                "values": {"color": [1.0, 0.5, 0.0]}
            }))
            .unwrap();
        doc.project.node_presets.insert(preset.id, preset);
    }
    let report = st
        .save(&doc, &loaded.location, &base.digest, &SaveOpts::default())
        .unwrap();
    assert_eq!(report.files_written, 1, "only project.json changes");
    drop(loaded);
    let back = st.open(&path, &OpenOpts::default()).unwrap();
    let names: Vec<&str> = back
        .doc
        .project
        .node_presets
        .values()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(names, ["Alpha", "Zeta"]);
    let mut want = doc.project.node_presets.clone();
    want.sort_keys();
    assert_eq!(back.doc.project.node_presets, want);
}
