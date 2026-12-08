//! Render backend selection and device loss (01 §8.4). Startup tries
//! `lux_render::gpu::GpuContext::new`; on success compiles target `BackendKind::Gpu`, else the
//! CPU. A `DeviceLostEvent` makes Control schedule a full CPU recompile (`EngineCaps` with
//! `backend = Cpu`); Render keeps presenting the last good frame (hold) until that swap lands,
//! never blocking. `lux-engine doctor` reports the adapter and the reason for any fallback.
//!
//! A lost device is re-created in the background (`crate::gpu_recovery`, 01 §8.4, E9): bounded
//! attempts with backoff, stopped by a flap guard (a flapping driver must not make the show flap
//! between backends); the engine then installs the new device as [`BackendState::Gpu`]. The
//! operator retry (`engine.gpu_retry`) goes through the same worker, never blocking Control;
//! [`BackendState::retry`] is the blocking equivalent for callers without a worker.
//!
//! **Owner:** gpu agent.

use std::sync::Arc;

use lux_graph::caps::{BackendKind, EngineCaps};
use lux_render::gpu::{DeviceLostEvent, GpuContext, GpuInitError, GpuOptions, PipelineCache};

/// Default memory budget of a compile (transient arena + persistent state, 02 §6.13 `E0601`).
pub const DEFAULT_MEM_BUDGET: u64 = 1 << 30;

/// Backend state owned by Control.
#[derive(Debug)]
#[non_exhaustive]
pub enum BackendState {
    /// CPU only (no adapter, disabled, or after loss). Carries the reason for `doctor`.
    Cpu {
        /// Why not GPU.
        reason: String,
    },
    /// GPU active.
    Gpu(Arc<GpuContext>),
}

impl BackendState {
    /// Initialise at startup (blocking; Control).
    #[must_use]
    pub fn init(opts: &GpuOptions, cpu_threads: u16) -> (Self, EngineCaps) {
        match GpuContext::new(opts) {
            Ok(ctx) => {
                tracing::info!(adapter = %ctx.describe(), "GPU backend active");
                let caps = ctx.engine_caps(cpu_threads, DEFAULT_MEM_BUDGET);
                (Self::Gpu(ctx), caps)
            }
            Err(e) => {
                let reason = match &e {
                    GpuInitError::Disabled => "GPU disabled by configuration".to_owned(),
                    other => other.to_string(),
                };
                tracing::info!(%reason, "CPU backend (no GPU)");
                (Self::Cpu { reason }, EngineCaps::cpu(cpu_threads))
            }
        }
    }

    /// Handle a device loss: switch to CPU and return the caps for the recompile.
    ///
    /// The old [`GpuContext`] is dropped here (Control); GPU objects still referenced by the
    /// running program stay valid handles of a dead device until the CPU swap retires them
    /// through the Graveyard.
    pub fn on_device_lost(&mut self, ev: &DeviceLostEvent, cpu_threads: u16) -> EngineCaps {
        tracing::warn!(epoch = ev.epoch.0, reason = %ev.reason, "GPU device lost; recompiling for CPU");
        *self = Self::Cpu {
            reason: format!("device lost at epoch {}: {}", ev.epoch.0, ev.reason),
        };
        EngineCaps::cpu(cpu_threads)
    }

    /// Polls the active device for a loss (Control tick). Returns the event once, after which
    /// the state is already [`BackendState::Cpu`] and the returned caps target the CPU.
    pub fn poll_lost(&mut self, cpu_threads: u16) -> Option<(DeviceLostEvent, EngineCaps)> {
        let Self::Gpu(ctx) = self else { return None };
        let ev = ctx.take_lost_event()?;
        let caps = self.on_device_lost(&ev, cpu_threads);
        Some((ev, caps))
    }

    /// Tries the GPU again (explicit operator action; blocking). Keeps the CPU state and its
    /// reason updated on failure.
    pub fn retry(&mut self, opts: &GpuOptions, cpu_threads: u16) -> EngineCaps {
        let (state, caps) = Self::init(opts, cpu_threads);
        *self = state;
        caps
    }

    /// Which backend compiles target.
    #[must_use]
    pub fn kind(&self) -> BackendKind {
        match self {
            Self::Cpu { .. } => BackendKind::Cpu,
            Self::Gpu(_) => BackendKind::Gpu,
        }
    }

    /// The device, when the GPU is active.
    #[must_use]
    pub fn gpu(&self) -> Option<&Arc<GpuContext>> {
        match self {
            Self::Gpu(ctx) => Some(ctx),
            Self::Cpu { .. } => None,
        }
    }

    /// Capabilities of the next compile.
    #[must_use]
    pub fn caps(&self, cpu_threads: u16) -> EngineCaps {
        match self {
            Self::Gpu(ctx) => ctx.engine_caps(cpu_threads, DEFAULT_MEM_BUDGET),
            Self::Cpu { .. } => EngineCaps::cpu(cpu_threads),
        }
    }

    /// `doctor` checks describing the backend (adapter, limits, features, error counters).
    #[must_use]
    pub fn doctor_checks(&self) -> Vec<DoctorLine> {
        match self {
            Self::Gpu(ctx) => {
                let c = &ctx.caps;
                let errors = ctx.uncaptured_errors();
                vec![
                    DoctorLine::info("adapter", ctx.describe()),
                    DoctorLine::info(
                        "limits",
                        format!(
                            "{} storage buffers/stage, {} MiB max binding, workgroup x {}, \
                             {} groups/dim, tex2d {}",
                            c.max_storage_buffers_per_stage,
                            c.max_storage_buffer_binding_size >> 20,
                            c.max_workgroup_size_x,
                            c.max_workgroups_per_dimension,
                            c.max_texture_dimension_2d
                        ),
                    ),
                    DoctorLine::info(
                        "features",
                        format!(
                            "rgba16float storage {}, shader-f16 {}, software {}",
                            c.storage_rgba16f, c.shader_f16, c.software
                        ),
                    ),
                    DoctorLine {
                        name: "uncaptured errors",
                        detail: match ctx.last_uncaptured_error() {
                            Some(last) => format!("{errors} (last: {last})"),
                            None => errors.to_string(),
                        },
                        warn: errors > 0,
                    },
                ]
            }
            Self::Cpu { reason } => vec![DoctorLine::info(
                "backend",
                format!("GPU not used ({reason}); CPU backend"),
            )],
        }
    }

    /// `doctor` lines describing the backend (`name: detail`).
    #[must_use]
    pub fn doctor_lines(&self) -> Vec<String> {
        self.doctor_checks()
            .into_iter()
            .map(|l| format!("gpu {}: {}", l.name, l.detail))
            .collect()
    }
}

/// One `lux-engine doctor` line of the `gpu` section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DoctorLine {
    /// What is reported.
    pub name: &'static str,
    /// Value / remedy.
    pub detail: String,
    /// Worth a warning (otherwise informational: a CPU-only engine is a valid setup).
    pub warn: bool,
}

impl DoctorLine {
    fn info(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            detail: detail.into(),
            warn: false,
        }
    }
}

/// Probes the GPU the way the engine would at startup (`LUX_GPU`, `LUX_GPU_BACKENDS`) and
/// describes the result for `lux-engine doctor`. Blocking; creates and drops a device.
#[must_use]
pub fn doctor_probe() -> Vec<DoctorLine> {
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .try_into()
        .unwrap_or(u16::MAX);
    let (state, _) = BackendState::init(&GpuOptions::default().with_env(), threads);
    state.doctor_checks()
}

/// Compile-side GPU resources shared by every compile job: the device (if any) and the
/// pipeline cache (02 §6.14). Cloned into Worker jobs; the cache is flushed on device change.
#[derive(Clone, Debug, Default)]
pub struct GpuCompileCx {
    /// Device for pipeline creation (`None` on the CPU backend).
    pub gpu: Option<Arc<GpuContext>>,
    /// Pipeline cache.
    pub pipelines: Arc<PipelineCache>,
}

impl GpuCompileCx {
    /// Context for `state` (keeps the cache; drops pipelines of another device).
    #[must_use]
    pub fn for_state(&self, state: &BackendState) -> Self {
        let gpu = state.gpu().cloned();
        if gpu.is_none() {
            self.pipelines.clear();
        }
        Self {
            gpu,
            pipelines: Arc::clone(&self.pipelines),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lux_core::Epoch;

    #[test]
    fn disabled_gpu_falls_back_to_cpu_with_reason() {
        let opts = GpuOptions {
            disabled: true,
            ..GpuOptions::default()
        };
        let (state, caps) = BackendState::init(&opts, 4);
        assert_eq!(caps.backend, BackendKind::Cpu);
        assert_eq!(caps.cpu_threads, 4);
        assert!(caps.gpu.is_none());
        assert_eq!(state.kind(), BackendKind::Cpu);
        assert!(state.doctor_lines()[0].contains("disabled"));
        let checks = state.doctor_checks();
        assert_eq!(checks.len(), 1);
        assert!(!checks[0].warn, "a CPU-only engine is not a warning");
    }

    #[test]
    fn device_loss_switches_to_cpu() {
        let mut state = BackendState::Cpu {
            reason: "test".into(),
        };
        let ev = DeviceLostEvent {
            epoch: Epoch(7),
            reason: "Destroyed".into(),
        };
        let caps = state.on_device_lost(&ev, 2);
        assert_eq!(caps.backend, BackendKind::Cpu);
        match state {
            BackendState::Cpu { reason } => assert!(reason.contains("epoch 7")),
            BackendState::Gpu(_) => panic!("must be CPU after loss"),
        }
    }
}
