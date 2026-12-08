//! On-disk layout of a `.lux` project directory (06 §16.1, ERRATA E18).
//!
//! 06 §16.1 is the single authority for project file names and schema tags. This module holds
//! the path constants, the kind table ([`KINDS`]) with the version this build writes, the
//! classification of relative paths ([`classify`]) and the generated VCS files (06 §16.9).
//! The M0 read-only loader (`lux_model::load`) reads a subset of the same layout; its paths
//! agree with the constants here.

/// `project.json`.
pub const PROJECT_JSON: &str = "project.json";
/// `stage/stage.json`.
pub const STAGE_JSON: &str = "stage/stage.json";
/// `stage/props.json`.
pub const PROPS_JSON: &str = "stage/props.json";
/// `stage/controllers.json`.
pub const CONTROLLERS_JSON: &str = "stage/controllers.json";
/// `stage/groups.json` (saved selections).
pub const GROUPS_JSON: &str = "stage/groups.json";
/// `stage/canvases.json` (M1e: canvases and their slot order).
pub const CANVASES_JSON: &str = "stage/canvases.json";
/// `stage/scenery.json` (M1e: scenery objects and named views).
pub const SCENERY_JSON: &str = "stage/scenery.json";
/// `stage/color_profiles.json`.
pub const COLOR_PROFILES_JSON: &str = "stage/color_profiles.json";
/// `stage/power.json`.
pub const POWER_JSON: &str = "stage/power.json";
/// Graph directory (`content/graphs/<GraphId>.json`).
pub const GRAPHS_DIR: &str = "content/graphs";
/// `performance/mixer.json`.
pub const MIXER_JSON: &str = "performance/mixer.json";
/// Asset index.
pub const ASSET_INDEX: &str = "assets/index.json";
/// Content-addressed blobs: `assets/blobs/sha256/<ab>/<hash>.<ext>`.
pub const ASSET_BLOBS: &str = "assets/blobs/sha256";
/// Streaming import staging directory.
pub const ASSET_INCOMING: &str = "assets/.incoming";
/// Autosave directory.
pub const AUTOSAVE_DIR: &str = ".autosave";
/// Clean-shutdown marker inside [`AUTOSAVE_DIR`].
pub const CLEAN_MARKER: &str = ".autosave/clean";
/// Interrupted-save marker inside [`AUTOSAVE_DIR`].
pub const SAVING_MARKER: &str = ".autosave/saving.json";
/// Project lock.
pub const LOCK_FILE: &str = ".autosave/lock.json";
/// Autosave session record (session id and last successful save) inside [`AUTOSAVE_DIR`].
pub const SESSION_FILE: &str = ".autosave/session.json";
/// Regenerable cache directory.
pub const CACHE_DIR: &str = ".cache";
/// Backups (pre-migration zips, quarantine).
pub const BACKUP_DIR: &str = ".backup";
/// Quarantined corrupt files (06 §18.2, `E0807`).
pub const QUARANTINE_DIR: &str = ".backup/quarantine";
/// Asset GC "trash" (blobs moved here instead of unlinked when `use_trash`).
pub const TRASH_DIR: &str = ".backup/trash";
/// Per-user presentation state; never part of the Document (ERRATA E18).
pub const USER_DIR: &str = ".user";
/// Generated `.gitignore`.
pub const GITIGNORE: &str = ".gitignore";
/// Generated `.gitattributes`.
pub const GITATTRIBUTES: &str = ".gitattributes";
/// Template marker (templates only, 06 §20.1).
pub const TEMPLATE_JSON: &str = "template.json";

/// File names inside an autosave directory (relative to it).
pub mod autosave {
    /// Clean-shutdown marker.
    pub const CLEAN: &str = "clean";
    /// Interrupted-save marker.
    pub const SAVING: &str = "saving.json";
    /// Session record.
    pub const SESSION: &str = "session.json";
    /// Lock.
    pub const LOCK: &str = "lock.json";
    /// Snapshot metadata file inside a snapshot directory.
    pub const SNAPSHOT_JSON: &str = "snapshot.json";
    /// Previous session's archived autosave artifacts.
    pub const PREV_SESSION: &str = "prev-session";

    /// Snapshot directory name for a rev (zero-padded so lexical order == rev order).
    #[must_use]
    pub fn snapshot_dir_name(rev: u64) -> String {
        format!("snap-{rev:020}")
    }

    /// Journal file name for a snapshot rev.
    #[must_use]
    pub fn journal_file_name(snapshot_rev: u64) -> String {
        format!("journal-{snapshot_rev:020}.ndjson")
    }

    /// Parses `snap-<rev>` back to the rev.
    #[must_use]
    pub fn parse_snapshot_dir_name(name: &str) -> Option<u64> {
        let digits = name.strip_prefix("snap-")?;
        (digits.len() == 20 && digits.bytes().all(|b| b.is_ascii_digit()))
            .then(|| digits.parse().ok())
            .flatten()
    }

    /// Parses `journal-<rev>.ndjson` back to the snapshot rev.
    #[must_use]
    pub fn parse_journal_file_name(name: &str) -> Option<u64> {
        let digits = name.strip_prefix("journal-")?.strip_suffix(".ndjson")?;
        (digits.len() == 20 && digits.bytes().all(|b| b.is_ascii_digit()))
            .then(|| digits.parse().ok())
            .flatten()
    }
}

/// Relative blob path for a hash and extension.
#[must_use]
pub fn blob_path(sha256_hex: &str, ext: &str) -> String {
    let shard = sha256_hex.get(..2).unwrap_or("00");
    if ext.is_empty() {
        format!("{ASSET_BLOBS}/{shard}/{sha256_hex}")
    } else {
        format!("{ASSET_BLOBS}/{shard}/{sha256_hex}.{ext}")
    }
}

/// Snapshot directory for a rev, relative to the project root.
#[must_use]
pub fn snapshot_dir(rev: u64) -> String {
    format!("{AUTOSAVE_DIR}/{}", autosave::snapshot_dir_name(rev))
}

/// Journal file for a snapshot rev, relative to the project root.
#[must_use]
pub fn journal_file(snapshot_rev: u64) -> String {
    format!(
        "{AUTOSAVE_DIR}/{}",
        autosave::journal_file_name(snapshot_rev)
    )
}

/// Graph file path for a graph id text.
#[must_use]
pub fn graph_file(id: &str) -> String {
    format!("{GRAPHS_DIR}/{id}.json")
}

/// One versioned kind of 06 §16.1 / §16.2: name and the `(major, minor, patch)` this build
/// writes. Every kind is at 1.0.0 in M1.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct KindInfo {
    /// Kind name, e.g. `"luxgraph/graph"`.
    pub kind: &'static str,
    /// Version written by this build.
    pub version: (u32, u32, u32),
    /// First app version that can read this kind version (`app.min_version`, 06 §16.3).
    pub since_app: &'static str,
}

const fn k(kind: &'static str) -> KindInfo {
    KindInfo {
        kind,
        version: (1, 0, 0),
        since_app: "0.1.0",
    }
}

/// Kind names.
pub mod kind {
    /// `project.json`.
    pub const PROJECT: &str = "luxgraph/project";
    /// `stage/stage.json`.
    pub const STAGE: &str = "luxgraph/stage";
    /// `stage/props.json`.
    pub const PROPS: &str = "luxgraph/props";
    /// `stage/fixtures.json`.
    pub const FIXTURES: &str = "luxgraph/fixtures";
    /// `stage/groups.json`.
    pub const GROUPS: &str = "luxgraph/groups";
    /// `stage/canvases.json`.
    pub const CANVASES: &str = "luxgraph/canvases";
    /// `stage/surfaces.json`.
    pub const SURFACES: &str = "luxgraph/surfaces";
    /// `stage/controllers.json`.
    pub const CONTROLLERS: &str = "luxgraph/controllers";
    /// `stage/scenery.json`.
    pub const SCENERY: &str = "luxgraph/scenery";
    /// `stage/power.json`.
    pub const POWER: &str = "luxgraph/power";
    /// `stage/color_profiles.json`.
    pub const COLOR_PROFILES: &str = "luxgraph/color-profiles";
    /// `stage/ic_overrides.json`.
    pub const IC_DB: &str = "luxgraph/ic-db";
    /// `content/graphs/*.json`, `content/library/**`.
    pub const GRAPH: &str = "luxgraph/graph";
    /// `performance/mixer.json`.
    pub const MIXER: &str = "luxgraph/mixer";
    /// `performance/clips/*.json`.
    pub const CLIP: &str = "luxgraph/clip";
    /// `performance/scenes.json`.
    pub const SCENES: &str = "luxgraph/scenes";
    /// `performance/cues.json`.
    pub const CUES: &str = "luxgraph/cues";
    /// `performance/arrangement/arrangement.json`.
    pub const ARRANGEMENT: &str = "luxgraph/arrangement";
    /// `performance/arrangement/tracks/*.json`.
    pub const TRACK_LANE: &str = "luxgraph/track-lane";
    /// `performance/arrangement/groups/*.json`.
    pub const LANE_GROUP: &str = "luxgraph/lane-group";
    /// `mappings/modulators.json`.
    pub const MODULATORS: &str = "luxgraph/modulators";
    /// `mappings/macros.json`.
    pub const MACROS: &str = "luxgraph/macros";
    /// `mappings/mappings.json`.
    pub const MAPPINGS: &str = "luxgraph/mappings";
    /// `mappings/routes.json`.
    pub const ROUTES: &str = "luxgraph/routes";
    /// `mappings/profiles/*.json`.
    pub const CONTROLLER_PROFILE: &str = "luxgraph/controller-profile";
    /// `assets/index.json`.
    pub const ASSETS: &str = "luxgraph/assets";
    /// `.autosave/snap-*/snapshot.json`.
    pub const AUTOSAVE_SNAPSHOT: &str = "luxgraph/autosave-snapshot";
    /// `.autosave/session.json`.
    pub const AUTOSAVE_SESSION: &str = "luxgraph/autosave-session";
    /// `.autosave/saving.json`.
    pub const SAVING: &str = "luxgraph/saving";
    /// Journal header line.
    pub const JOURNAL: &str = "luxgraph/journal";
    /// Command pseudo-kind pinned in journal headers.
    pub const COMMANDS: &str = "luxgraph/commands";
    /// `template.json`.
    pub const TEMPLATE: &str = "luxgraph/template";
}

/// Every versioned kind with the version this build writes (06 §16.1, §16.2).
pub const KINDS: &[KindInfo] = &[
    k(kind::PROJECT),
    k(kind::STAGE),
    k(kind::PROPS),
    k(kind::FIXTURES),
    k(kind::GROUPS),
    k(kind::CANVASES),
    k(kind::SURFACES),
    k(kind::CONTROLLERS),
    k(kind::SCENERY),
    k(kind::POWER),
    k(kind::COLOR_PROFILES),
    k(kind::IC_DB),
    k(kind::GRAPH),
    k(kind::MIXER),
    k(kind::CLIP),
    k(kind::SCENES),
    k(kind::CUES),
    k(kind::ARRANGEMENT),
    k(kind::TRACK_LANE),
    k(kind::LANE_GROUP),
    k(kind::MODULATORS),
    k(kind::MACROS),
    k(kind::MAPPINGS),
    k(kind::ROUTES),
    k(kind::CONTROLLER_PROFILE),
    k(kind::ASSETS),
    k(kind::AUTOSAVE_SNAPSHOT),
    k(kind::AUTOSAVE_SESSION),
    k(kind::SAVING),
    k(kind::JOURNAL),
    k(kind::COMMANDS),
    k(kind::TEMPLATE),
];

/// Kind info by name.
#[must_use]
pub fn kind_info(kind: &str) -> Option<&'static KindInfo> {
    KINDS.iter().find(|k| k.kind == kind)
}

/// Current `(major, minor)` of a kind, for the migration framework.
#[must_use]
pub fn current_version(kind: &str) -> Option<(u64, u64)> {
    kind_info(kind).map(|k| (u64::from(k.version.0), u64::from(k.version.1)))
}

/// The schema tag text this build writes for `kind`, e.g. `"luxgraph/graph@1.0.0"`.
#[must_use]
pub fn tag_text(kind: &str) -> String {
    match kind_info(kind) {
        Some(k) => format!("{}@{}.{}.{}", k.kind, k.version.0, k.version.1, k.version.2),
        None => format!("{kind}@1.0.0"),
    }
}

/// The schema tag this build writes for `kind`.
#[must_use]
pub fn tag(kind: &str) -> lux_model::SchemaTag {
    let (ma, mi, pa) = kind_info(kind).map_or((1, 0, 0), |k| k.version);
    lux_model::SchemaTag::new(kind, ma, mi, pa)
}

/// What a project-relative path is.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PathClass {
    /// A versioned file this build reads and writes (part of the Document).
    Managed(&'static str),
    /// A versioned file of a later milestone: kept untouched, reported `I0803`.
    Later(&'static str),
    /// Content-addressed blob or other asset-store internals.
    AssetStore,
    /// Reserved, regenerable or engine-private directories (`.autosave`, `.cache`, `.backup`,
    /// `.user`, `.git`, generated VCS files, `template.json`).
    Reserved,
    /// Anything else: preserved untouched, reported once (`I0802`, F-5).
    Unknown,
}

/// Classifies a `/`-separated project-relative path.
#[must_use]
pub fn classify(rel: &str) -> PathClass {
    let json = rel.ends_with(".json");
    let first = rel.split('/').next().unwrap_or("");
    if first.starts_with('.') {
        return PathClass::Reserved;
    }
    match rel {
        PROJECT_JSON => return PathClass::Managed(kind::PROJECT),
        STAGE_JSON => return PathClass::Managed(kind::STAGE),
        PROPS_JSON => return PathClass::Managed(kind::PROPS),
        CONTROLLERS_JSON => return PathClass::Managed(kind::CONTROLLERS),
        GROUPS_JSON => return PathClass::Managed(kind::GROUPS),
        CANVASES_JSON => return PathClass::Managed(kind::CANVASES),
        SCENERY_JSON => return PathClass::Managed(kind::SCENERY),
        COLOR_PROFILES_JSON => return PathClass::Managed(kind::COLOR_PROFILES),
        POWER_JSON => return PathClass::Managed(kind::POWER),
        MIXER_JSON => return PathClass::Managed(kind::MIXER),
        ASSET_INDEX => return PathClass::Managed(kind::ASSETS),
        TEMPLATE_JSON => return PathClass::Reserved,
        "stage/fixtures.json" => return PathClass::Later(kind::FIXTURES),
        "stage/surfaces.json" => return PathClass::Later(kind::SURFACES),
        "stage/ic_overrides.json" => return PathClass::Later(kind::IC_DB),
        "performance/scenes.json" => return PathClass::Later(kind::SCENES),
        "performance/cues.json" => return PathClass::Later(kind::CUES),
        "performance/arrangement/arrangement.json" => return PathClass::Later(kind::ARRANGEMENT),
        "mappings/modulators.json" => return PathClass::Later(kind::MODULATORS),
        "mappings/macros.json" => return PathClass::Later(kind::MACROS),
        "mappings/mappings.json" => return PathClass::Later(kind::MAPPINGS),
        "mappings/routes.json" => return PathClass::Later(kind::ROUTES),
        _ => {}
    }
    if rel.starts_with("assets/") {
        return PathClass::AssetStore;
    }
    let in_dir = |dir: &str| {
        rel.strip_prefix(dir)
            .and_then(|r| r.strip_prefix('/'))
            .is_some_and(|name| !name.contains('/') && json)
    };
    if in_dir(GRAPHS_DIR) {
        return PathClass::Managed(kind::GRAPH);
    }
    if rel.starts_with("content/library/") && json {
        return PathClass::Later(kind::GRAPH);
    }
    if in_dir("performance/clips") {
        return PathClass::Later(kind::CLIP);
    }
    if in_dir("performance/arrangement/tracks") {
        return PathClass::Later(kind::TRACK_LANE);
    }
    if in_dir("performance/arrangement/groups") {
        return PathClass::Later(kind::LANE_GROUP);
    }
    if in_dir("mappings/profiles") {
        return PathClass::Later(kind::CONTROLLER_PROFILE);
    }
    PathClass::Unknown
}

/// Contents of the generated `.gitignore` (06 §16.1, §16.9).
pub const GITIGNORE_CONTENT: &str = "\
# Generated by LuxGraph. Regenerable and machine-local state; never versioned.
/.autosave/
/.cache/
/.backup/
/.user/
/assets/.incoming/
*.tmp-*
";

/// Contents of the generated `.gitattributes` (06 §16.9). With `lfs`, the blob tree is routed
/// through Git LFS.
#[must_use]
pub fn gitattributes_content(lfs: bool) -> String {
    let blobs = if lfs {
        "assets/blobs/** filter=lfs diff=lfs merge=lfs -text\n"
    } else {
        "assets/blobs/** binary\n"
    };
    format!(
        "# Generated by LuxGraph.\n*.json text eol=lf\n*.ndjson text eol=lf\n{blobs}*.lxauto binary\n*.lxpts binary\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(blob_path("abcd", "png"), "assets/blobs/sha256/ab/abcd.png");
        assert_eq!(snapshot_dir(42), ".autosave/snap-00000000000000000042");
        assert_eq!(
            journal_file(7),
            ".autosave/journal-00000000000000000007.ndjson"
        );
        assert_eq!(
            autosave::parse_snapshot_dir_name(&autosave::snapshot_dir_name(42)),
            Some(42)
        );
        assert_eq!(
            autosave::parse_journal_file_name(&autosave::journal_file_name(9)),
            Some(9)
        );
        assert_eq!(autosave::parse_snapshot_dir_name("snap-12"), None);
        assert_eq!(
            autosave::parse_snapshot_dir_name("snap-00000000000000000042.tmp"),
            None
        );
    }

    #[test]
    fn classification() {
        assert_eq!(classify("project.json"), PathClass::Managed(kind::PROJECT));
        assert_eq!(
            classify("content/graphs/01JFG000000000000000GR0001.json"),
            PathClass::Managed(kind::GRAPH)
        );
        assert_eq!(classify("content/graphs/sub/x.json"), PathClass::Unknown);
        assert_eq!(classify("content/graphs/notes.txt"), PathClass::Unknown);
        assert_eq!(
            classify("performance/clips/01JD.json"),
            PathClass::Later(kind::CLIP)
        );
        assert_eq!(classify(".autosave/lock.json"), PathClass::Reserved);
        assert_eq!(classify(".gitignore"), PathClass::Reserved);
        assert_eq!(
            classify("assets/blobs/sha256/ab/abcd.png"),
            PathClass::AssetStore
        );
        assert_eq!(
            classify("assets/index.json"),
            PathClass::Managed(kind::ASSETS)
        );
        assert_eq!(classify("README.md"), PathClass::Unknown);
    }

    #[test]
    fn kinds_are_unique_and_at_one() {
        let mut names: Vec<_> = KINDS.iter().map(|k| k.kind).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), KINDS.len());
        assert!(KINDS.iter().all(|k| k.version == (1, 0, 0)));
        assert_eq!(tag_text(kind::GRAPH), "luxgraph/graph@1.0.0");
        assert_eq!(current_version(kind::MIXER), Some((1, 0)));
        assert_eq!(current_version("luxgraph/nope"), None);
    }
}
