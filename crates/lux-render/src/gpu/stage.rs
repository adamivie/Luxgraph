//! `StageGpu`: the device side of the M1e stage upload contract (03 §9.5,
//! `lux_stage::gpu`), implemented on [`GpuContext`].
//!
//! The stage compiler packs byte images of the eight StageGpu buffers
//! ([`lux_stage::gpu::pack_upload`]); [`StageGpu`] keeps them resident on the device as bind
//! group 1 of every generated kernel ([`PixelColumns`] indexed by
//! [`StageBufferKind::binding`]):
//!
//! | Plan | What happens on the device |
//! |---|---|
//! | [`StageUploadPlan::Full`] (first upload, topology change) | eight **new** buffers sized to the upload, written through the upload belt; the previous set is handed to [`GpuContext::retire`] (the bind groups of epochs still running keep their own handles until the Graveyard retires those epochs) |
//! | [`StageUploadPlan::GeometryOnly`] | the header, position and emitter-range buffers are rewritten **in place** through the belt (sizes are checked first, [`StageGpuError::SizeChanged`]); every bind group stays valid, so the running epoch's kernels see the new positions without a recompile |
//! | [`StageUploadPlan::Unchanged`] | nothing |
//!
//! # Threads and real-time rules
//!
//! `StageGpu` lives in the compile-side GPU state (`lux_engine::compile`) and runs on the
//! Compiler thread; Render never calls it. All copies of one upload are staged into one
//! [`UploadBelt`] slot and recorded into **one** command buffer, submitted once, so an upload
//! is atomic with respect to Render's frame submissions (queue order): a frame sees either the
//! old or the new geometry, never a mix. The belt's staging buffers are persistently mapped and
//! reused; when every slot is still in flight the upload waits (bounded, Compiler thread) for
//! one to come back instead of falling back to per-buffer `write_buffer` calls, which would
//! break that atomicity. Nothing here allocates or blocks on Render.

use std::sync::Arc;

use lux_stage::gpu::{
    StageBufferKind, StageGpuError, StageGpuSink, StageUpload, StageUploadPlan, pack_upload,
};
use lux_stage::pixel_table::{GeometryVersion, PixelTable, TopologyVersion};

use super::device::{GpuContext, RETIRE_WAIT};
use super::executor::PixelColumns;
use super::scope;
use super::upload::UploadBelt;

/// Counters of a [`StageGpu`] (tests, diagnostics).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct StageGpuStats {
    /// Full uploads (new buffer sets).
    pub full: u64,
    /// Geometry-only uploads (in place).
    pub geometry: u64,
    /// Buffers written in total.
    pub writes: u64,
    /// Buffer writes that went through `Queue::write_buffer` instead of the belt (stays 0
    /// unless the device misbehaves; correctness never depends on it).
    pub belt_fallbacks: u64,
}

/// One resident set of the eight StageGpu buffers.
#[derive(Clone, Debug)]
pub struct StageBuffers {
    buffers: Box<[wgpu::Buffer]>,
    generation: u64,
}

impl StageBuffers {
    /// The buffer of `kind`.
    #[must_use]
    pub fn get(&self, kind: StageBufferKind) -> Option<&wgpu::Buffer> {
        self.buffers.get(kind.binding() as usize)
    }

    /// Bind group 1 as [`PixelColumns`] (column `b` = binding `b`; shared handles).
    #[must_use]
    pub fn columns(&self) -> PixelColumns {
        PixelColumns {
            columns: self.buffers.clone(),
        }
    }

    /// Set number: increments with every full upload of a [`StageGpu`].
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

/// Device-resident stage buffers of one [`GpuContext`] (see the module docs).
#[derive(Debug)]
pub struct StageGpu {
    ctx: Arc<GpuContext>,
    current: Option<StageBuffers>,
    resident: Option<(TopologyVersion, GeometryVersion)>,
    belt: Option<UploadBelt>,
    belt_capacity: u64,
    generation: u64,
    stats: StageGpuStats,
}

impl StageGpu {
    /// An empty residency on `ctx` (nothing uploaded yet).
    #[must_use]
    pub fn new(ctx: Arc<GpuContext>) -> Self {
        Self {
            ctx,
            current: None,
            resident: None,
            belt: None,
            belt_capacity: 0,
            generation: 0,
            stats: StageGpuStats::default(),
        }
    }

    /// The device.
    #[must_use]
    pub fn context(&self) -> &Arc<GpuContext> {
        &self.ctx
    }

    /// Brings the device up to date with `table` (packs what changed and applies it):
    /// returns the plan that was applied. Compiler thread.
    ///
    /// # Errors
    /// [`StageGpuError`] (device lost or rejected the upload); the residency is unchanged.
    pub fn sync(&mut self, table: &PixelTable) -> Result<StageUploadPlan, StageGpuError> {
        let upload = pack_upload(table, self.resident());
        self.apply(&upload)?;
        Ok(upload.plan)
    }

    /// The resident buffer set (`None` before the first full upload).
    #[must_use]
    pub fn buffers(&self) -> Option<&StageBuffers> {
        self.current.as_ref()
    }

    /// Bind group 1 of the resident set, if `table` is what is resident.
    #[must_use]
    pub fn columns_for(&self, table: &PixelTable) -> Option<PixelColumns> {
        let resident = self.resident?;
        if resident != (table.topo_version, table.geom_version) {
            return None;
        }
        self.current.as_ref().map(StageBuffers::columns)
    }

    /// Counters.
    #[must_use]
    pub fn stats(&self) -> StageGpuStats {
        self.stats
    }

    fn create_set(&mut self, upload: &StageUpload) -> Result<StageBuffers, StageGpuError> {
        let device = &self.ctx.device;
        let mut sizes = [4u64; StageBufferKind::ALL.len()];
        for b in &upload.buffers {
            if let Some(s) = sizes.get_mut(b.kind.binding() as usize) {
                *s = (b.bytes.len() as u64).max(4).next_multiple_of(4);
            }
        }
        let buffers = scope::capture(device, || {
            StageBufferKind::ALL
                .iter()
                .zip(sizes)
                .map(|(kind, size)| {
                    // COPY_SRC: diagnostics and the readback tests verify the device bytes.
                    let base = wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
                    let usage = if kind.is_uniform() {
                        base | wgpu::BufferUsages::UNIFORM
                    } else {
                        base | wgpu::BufferUsages::STORAGE
                    };
                    device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("lux.stage"),
                        size,
                        usage,
                        mapped_at_creation: false,
                    })
                })
                .collect::<Box<[wgpu::Buffer]>>()
        })
        .map_err(|e| StageGpuError::Device(e.to_string()))?;
        self.generation += 1;
        Ok(StageBuffers {
            buffers,
            generation: self.generation,
        })
    }

    /// Makes sure the belt can hold `bytes` of staged copies in `writes` uploads.
    fn ensure_belt(&mut self, bytes: u64) {
        if self.belt.is_some() && self.belt_capacity >= bytes {
            return;
        }
        let capacity = bytes.max(self.belt_capacity);
        let fresh = UploadBelt::new(&self.ctx.device, capacity, StageBufferKind::ALL.len());
        if let Some(old) = self.belt.replace(fresh) {
            self.ctx.retire(old);
        }
        self.belt_capacity = capacity;
    }

    /// Stages every buffer of `upload` into `set` through the belt and submits the copies as
    /// one command buffer.
    fn write(&mut self, set: &StageBuffers, upload: &StageUpload) -> Result<(), StageGpuError> {
        let need: u64 = upload
            .buffers
            .iter()
            .map(|b| UploadBelt::footprint(b.bytes.len() as u64))
            .sum();
        self.ensure_belt(need);
        let ctx = Arc::clone(&self.ctx);
        let Some(belt) = self.belt.as_mut() else {
            return Err(StageGpuError::Device("no upload belt".to_owned()));
        };
        belt.begin();
        if !belt.is_ready() {
            // Every slot is still in flight: let the GPU catch up (Compiler thread, bounded)
            // so the whole upload goes through one slot, atomically.
            let _ = ctx.device.poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(RETIRE_WAIT),
            });
            belt.begin();
        }
        let before = belt.stats().fallback;
        let mut enc = ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("lux.stage.upload"),
            });
        let staged = scope::capture(&ctx.device, || {
            for b in &upload.buffers {
                if let Some(dst) = set.get(b.kind) {
                    belt.stage(&ctx.queue, dst, &b.bytes);
                }
            }
            belt.end(&mut enc);
            ctx.queue.submit(Some(enc.finish()));
        });
        // Non-blocking: lets earlier belt slots come back.
        let _ = ctx.device.poll(wgpu::PollType::Poll);
        staged.map_err(|e| StageGpuError::Device(e.to_string()))?;
        self.stats.belt_fallbacks += belt.stats().fallback - before;
        self.stats.writes += upload.buffers.len() as u64;
        Ok(())
    }
}

impl StageGpuSink for StageGpu {
    fn resident(&self) -> Option<(TopologyVersion, GeometryVersion)> {
        self.resident
    }

    fn apply(&mut self, upload: &StageUpload) -> Result<(), StageGpuError> {
        if self.ctx.is_lost() {
            return Err(StageGpuError::Device("the GPU device is lost".to_owned()));
        }
        match upload.plan {
            StageUploadPlan::Unchanged => return Ok(()),
            StageUploadPlan::GeometryOnly => {
                let Some(set) = self.current.clone().filter(|_| self.resident.is_some()) else {
                    return Err(StageGpuError::NoBase);
                };
                for b in &upload.buffers {
                    let size = set.get(b.kind).map(wgpu::Buffer::size);
                    let want = (b.bytes.len() as u64).max(4).next_multiple_of(4);
                    if size != Some(want) {
                        return Err(StageGpuError::SizeChanged(b.kind));
                    }
                }
                self.write(&set, upload)?;
                self.stats.geometry += 1;
            }
            StageUploadPlan::Full => {
                let set = self.create_set(upload)?;
                self.write(&set, upload)?;
                if let Some(old) = self.current.replace(set) {
                    // Epochs still bound to the old set hold their own handles; this drops
                    // ours after the GPU finished every submission (never on Render).
                    self.ctx.retire(old);
                }
                self.stats.full += 1;
            }
        }
        self.resident = Some((upload.header.topo_version, upload.header.geom_version));
        Ok(())
    }
}

impl Drop for StageGpu {
    fn drop(&mut self) {
        let set = self.current.take();
        let belt = self.belt.take();
        if set.is_some() || belt.is_some() {
            self.ctx.retire((set, belt));
        }
    }
}
