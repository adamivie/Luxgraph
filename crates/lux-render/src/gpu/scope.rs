//! Validation error scopes (02 §6.14): wrap pipeline/shader/resource creation, map errors to
//! `E0701` (shader/pipeline) or `E0601` (out of memory) at the compile layer.
//!
//! wgpu reports creation errors asynchronously: objects are always returned, possibly invalid,
//! and the error goes to the innermost matching error scope of the calling thread. [`capture`]
//! pushes an `OutOfMemory`, a `Validation` and an `Internal` scope, runs the closure and pops
//! them (blocking on the futures, which resolve immediately on native backends). Worker and
//! Control threads only.

use thiserror::Error;

/// A captured wgpu validation / OOM error.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum GpuValidationError {
    /// Validation (shader or layout).
    #[error("validation: {0}")]
    Validation(String),
    /// Out of memory.
    #[error("out of memory: {0}")]
    OutOfMemory(String),
    /// Internal driver / backend error (e.g. backend shader compiler failure).
    #[error("internal: {0}")]
    Internal(String),
    /// WGSL front-end or naga validation error at a source position (reported before any
    /// device call so diagnostics carry line/column and the node from the source map).
    #[error("shader {line}:{column}: {message}")]
    Shader {
        /// Message (naga's rendered diagnostic).
        message: String,
        /// 1-based line (0 if unknown).
        line: u32,
        /// 1-based column (0 if unknown).
        column: u32,
        /// Node the line was lowered from, if the source map covers it.
        node: Option<lux_core::id::NodeId>,
    },
    /// The kernel's declared bindings do not match the binding ABI (`wgsl::abi`).
    #[error("binding layout: {0}")]
    Layout(String),
    /// The device was lost; nothing can be created any more.
    #[error("device lost")]
    DeviceLost,
}

impl GpuValidationError {
    fn from_wgpu(err: wgpu::Error) -> Self {
        match err {
            wgpu::Error::OutOfMemory { .. } => Self::OutOfMemory(err.to_string()),
            wgpu::Error::Validation { .. } => Self::Validation(err.to_string()),
            wgpu::Error::Internal { .. } => Self::Internal(err.to_string()),
        }
    }
}

/// Run `f` inside `push_error_scope(Validation)` + `OutOfMemory` (+ `Internal`) and return the
/// first error. Blocking (polls the device); Worker threads only.
///
/// # Errors
/// [`GpuValidationError`].
pub fn capture<T>(device: &wgpu::Device, f: impl FnOnce() -> T) -> Result<T, GpuValidationError> {
    let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let value = f();
    // Pop in reverse order of the pushes.
    let internal = pollster::block_on(internal.pop());
    let validation = pollster::block_on(validation.pop());
    let oom = pollster::block_on(oom.pop());
    match validation.or(oom).or(internal) {
        Some(err) => Err(GpuValidationError::from_wgpu(err)),
        None => Ok(value),
    }
}
