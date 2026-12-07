//! Engine capabilities as the compiler sees them (01 §25 / ERRATA E21 `EngineCaps`, 02 §6.13
//! memory budget, 02 §7.4 storage-buffer limits).
//!
//! Pure data, no `wgpu`: the GPU owner fills a [`GpuCaps`] from the adapter
//! (`lux_render::gpu::GpuContext::caps`) and the engine passes the resulting [`EngineCaps`] into
//! every compile job. The compiler keys pipelines on [`EngineCaps::fingerprint`] (02 §6.14) and
//! picks the backend per graph with [`EngineCaps::backend`].
//!
//! **Owner:** gpu agent (the struct), graph agent (consumers). M1d skeleton.

use serde::{Deserialize, Serialize};

/// Which backend executes graph programs and the mixer (02 §6.1 phase 16, 01 §8.4).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum BackendKind {
    /// CPU reference backend (Pixel VM + CPU nodes). Always available.
    #[default]
    Cpu,
    /// `wgpu` compute backend; CPU nodes still run on the CPU and upload.
    Gpu,
}

/// GPU limits relevant to codegen and allocation (02 §7.4, §6.13).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GpuCaps {
    /// `max_storage_buffers_per_shader_stage` (codegen splits kernels above it; 02 §7.4 uses 8).
    pub max_storage_buffers_per_stage: u32,
    /// `max_storage_buffer_binding_size` in bytes.
    pub max_storage_buffer_binding_size: u64,
    /// `max_compute_workgroup_size_x`.
    pub max_workgroup_size_x: u32,
    /// `max_compute_workgroups_per_dimension`.
    pub max_workgroups_per_dimension: u32,
    /// `max_texture_dimension_2d`.
    pub max_texture_dimension_2d: u32,
    /// `rgba16float` usable as a storage texture (Texels domain, 02 §7.4).
    pub storage_rgba16f: bool,
    /// `SHADER_F16` feature present (else f16 is packed via `pack2x16float`).
    pub shader_f16: bool,
    /// Software adapter (lavapipe / llvmpipe / WARP). Recorded in diagnostics and tests.
    pub software: bool,
}

/// Capabilities handed to every compile (01 §25).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EngineCaps {
    /// Backend the next compile targets (falls back to [`BackendKind::Cpu`] on device loss).
    pub backend: BackendKind,
    /// GPU limits; `None` when no adapter is usable.
    pub gpu: Option<GpuCaps>,
    /// Logical CPU count used to size the render pool and Workers.
    pub cpu_threads: u16,
    /// Memory budget for transient arena + persistent state in bytes (02 §6.13 `E0601`).
    pub mem_budget: u64,
}

impl EngineCaps {
    /// CPU-only capabilities (`cpu_threads` logical CPUs, 1 GiB budget).
    #[must_use]
    pub const fn cpu(cpu_threads: u16) -> Self {
        Self {
            backend: BackendKind::Cpu,
            gpu: None,
            cpu_threads,
            mem_budget: 1 << 30,
        }
    }

    /// Stable 64-bit fingerprint folded into pipeline-cache keys (02 §6.14 `caps`).
    #[must_use]
    pub fn fingerprint(&self) -> u64 {
        const P: u64 = 0x0000_0100_0000_01b3;
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut mix = |v: u64| {
            for b in v.to_le_bytes() {
                h = (h ^ u64::from(b)).wrapping_mul(P);
            }
        };
        mix(match self.backend {
            BackendKind::Cpu => 1,
            BackendKind::Gpu => 2,
        });
        if let Some(g) = self.gpu {
            mix(u64::from(g.max_storage_buffers_per_stage));
            mix(g.max_storage_buffer_binding_size);
            mix(u64::from(g.max_workgroup_size_x));
            mix(u64::from(g.max_workgroups_per_dimension));
            mix(u64::from(g.max_texture_dimension_2d));
            mix(u64::from(g.storage_rgba16f) | (u64::from(g.shader_f16) << 1));
        }
        h
    }
}

impl Default for EngineCaps {
    fn default() -> Self {
        Self::cpu(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_depends_on_backend_and_limits() {
        let cpu = EngineCaps::cpu(4);
        let gpu_caps = GpuCaps {
            max_storage_buffers_per_stage: 8,
            max_storage_buffer_binding_size: 1 << 27,
            max_workgroup_size_x: 256,
            max_workgroups_per_dimension: 65_535,
            max_texture_dimension_2d: 8192,
            storage_rgba16f: true,
            shader_f16: false,
            software: true,
        };
        let gpu = EngineCaps {
            backend: BackendKind::Gpu,
            gpu: Some(gpu_caps),
            ..cpu
        };
        assert_ne!(cpu.fingerprint(), gpu.fingerprint());
        let more = EngineCaps {
            gpu: Some(GpuCaps {
                max_storage_buffers_per_stage: 16,
                ..gpu_caps
            }),
            ..gpu
        };
        assert_ne!(gpu.fingerprint(), more.fingerprint());
        // `software` is diagnostic only: same pipelines.
        let hw = EngineCaps {
            gpu: Some(GpuCaps {
                software: false,
                ..gpu_caps
            }),
            ..gpu
        };
        assert_eq!(gpu.fingerprint(), hw.fingerprint());
    }
}
