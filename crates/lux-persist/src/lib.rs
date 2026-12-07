//! # lux-persist
//!
//! Project persistence (06 §16–§19), M1a owner key **persistence**.
//!
//! The spec sketches `lux-model::canon` / `lux-model::migrate`; they live here so `lux-model`
//! stays I/O-free. The M0 read-only loader (`lux_model::load_project`) remains as the
//! reference parser until [`ProjectStore::open`] replaces it in the engine.
//!
//! | Module | Contents |
//! |---|---|
//! | [`canon`] | canonical JSON writer (C-1..C-9) and digests |
//! | [`migrate`] | [`FileMigration`], [`ProjectMigration`], [`MigrationRegistry`], [`ProjectTree`] (06 §17) |
//! | [`layout`] | on-disk layout of a `.lux` directory (06 §16.1) |
//! | [`store`] | [`ProjectStore`]: open / save / snapshots (06 §18) |
//! | [`codec`] | Document ⇄ canonical files, load repairs (06 §16, §18.2) |
//! | [`container`] | zip containers: safe extraction and deterministic packing (06 §16.10) |
//! | [`asset`] | [`AssetStore`] trait and the filesystem store (06 §16.7) |
//! | [`journal`] | autosave journal lines with CRC-32C (06 §19.2) |
//! | [`recovery`] | [`RecoveryCandidate`] (06 §19.4) |
//! | [`lock`] | project lock (06 §18.5) |
//! | [`template`] | built-in project templates (`Blank`) |
//! | [`tools`] | `project check` / `project fmt` |
//! | [`dirs`] | platform data / cache directories |
//! | [`worker`] | [`PersistWorker`]: the save/autosave worker thread Control talks to |
//!
//! Nothing here runs on a real-time thread.

pub mod asset;
pub mod canon;
pub mod codec;
pub mod container;
pub mod dirs;
mod fsutil;
pub mod journal;
pub mod layout;
pub mod lock;
pub mod migrate;
pub mod recovery;
pub mod store;
pub mod template;
pub mod tools;
pub mod worker;

pub use asset::{AssetError, AssetStore, FsAssetStore, GcPolicy, GcReport, VerifyMode};
pub use canon::{CanonError, Digest, file_digest, to_canonical_bytes};
pub use journal::{
    JournalError, JournalHeader, JournalLine, JournalUndoTag, JournalWriter, crc_hex, read_journal,
};
pub use lock::{LockHolder, LockOutcome, ProjectLock};
pub use migrate::{
    FileEntry, FileMigration, MigrateCx, MigrateError, MigrationRegistry, MigrationReport,
    ProjectMigration, ProjectTree,
};
pub use recovery::{RecoveryCandidate, RecoveryChoice, RecoveryPlan, ReplayReport};
pub use store::{
    LoadError, LoadLimits, LoadReport, LoadedProject, OpenOpts, ProjectDigest, ProjectLocation,
    ProjectStore, SaveError, SaveFormat, SaveOpts, SaveReport, StoreConfig,
};
pub use tools::{CheckReport, FmtReport, ToolError, check_project, fmt_project};
pub use worker::{PersistEvent, PersistJob, PersistWorker};
