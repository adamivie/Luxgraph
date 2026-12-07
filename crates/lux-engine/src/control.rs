//! The Control thread (M0): load the project, run the synchronous full compile, publish the
//! `ShowSwap`, resolve `--set` values to `ControlEvent::SetSlot { source: SourceTag::Script }`,
//! drop retired shows after epoch ack, and log telemetry every 5 s.

use crate::cli::{RenderFramesArgs, RunArgs};

/// Engine error surfaced to `main`.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// Project load failed.
    #[error(transparent)]
    Load(#[from] lux_model::LoadError),
    /// IC database failed to load.
    #[error(transparent)]
    IcDb(#[from] lux_ic::IcDbError),
    /// Thread or socket setup failed.
    #[error("startup failed: {0}")]
    Io(#[from] std::io::Error),
    /// A `--set` path/value was rejected.
    #[error("invalid --set {path}: {reason}")]
    BadSet {
        /// Path.
        path: String,
        /// Reason.
        reason: String,
    },
}

/// `lux-engine run`: boots all threads and runs until SIGINT/SIGTERM.
///
/// # Errors
/// [`EngineError`] on fatal startup problems.
pub fn run(args: &RunArgs) -> Result<(), EngineError> {
    let _ = args;
    unimplemented!("owner: lux-engine agent")
}

/// `lux-engine render-frames`: offline rendering with a `VirtualClock`.
///
/// # Errors
/// [`EngineError`] on load/IO problems.
pub fn render_frames(args: &RenderFramesArgs) -> Result<(), EngineError> {
    let _ = args;
    unimplemented!("owner: lux-engine agent")
}
