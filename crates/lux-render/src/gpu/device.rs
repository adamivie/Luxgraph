//! Device ownership (01 §25 `GpuContext`, §8.4 device loss).
//!
//! [`GpuContext::new`] enumerates adapters, ranks them (discrete → integrated → virtual →
//! other → software; native backends before GL), creates the device with the adapter's own
//! limits and installs two callbacks:
//!
//! * **device lost**: sets the lost flag (a relaxed atomic Render polls with
//!   [`GpuContext::is_lost`]) and stores a [`DeviceLostEvent`] for Control
//!   ([`GpuContext::take_lost_event`]). Control then recompiles the show for the CPU backend
//!   (`lux_engine::gpu_backend`); Render holds the last good frame until that swap lands;
//! * **uncaptured error**: counts and keeps the last message instead of wgpu's default
//!   handler, which panics (a panic on Render is never acceptable).
//!
//! Everything here is blocking and runs on Control or Worker threads; Render only reads the
//! atomics.

// The two `Mutex`es in `Shared` are written by wgpu's device-lost / uncaptured-error callbacks
// (with `try_lock`, never blocking there) and read by Control; `INSTANCES` is only locked by
// `GpuContext::new` (Control / startup); `GpuContext::pipelines` only by compile-side threads
// building a show. Render only reads the
// `lost` atomic (M1d-interfaces D10), so no lock is ever taken on an RT thread.
#![allow(
    clippy::disallowed_types,
    reason = "callback-to-Control mailboxes; never touched on Render (D10)"
)]

use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use lux_core::Epoch;
use lux_graph::caps::{BackendKind, EngineCaps, GpuCaps};
use thiserror::Error;

use super::executor::SystemKernels;
use super::scope::GpuValidationError;

/// Upper bound of the GPU wait in [`GpuContext::retire`].
pub const RETIRE_WAIT: Duration = Duration::from_secs(2);

/// Environment variable that disables the GPU (`0`, `off`, `false`, `cpu`).
pub const GPU_ENV: &str = "LUX_GPU";
/// Environment variable selecting the backends to try (`vulkan,gl,metal,dx12`).
pub const GPU_BACKENDS_ENV: &str = "LUX_GPU_BACKENDS";
/// Environment variable forcing the texel-buffer fallback ([`GpuOptions::no_storage_textures`]).
pub const NO_STORAGE_TEXTURES_ENV: &str = "LUX_GPU_NO_STORAGE_TEXTURES";
/// Whether a device times GPU work with timestamp queries (M1c-C1 X5).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GpuTimestamps {
    /// The device has `TIMESTAMP_QUERY`: kernel dispatches are timed.
    Measured,
    /// The adapter has no timestamp queries (some GL / WebGPU backends, old drivers).
    Unsupported,
    /// Supported but switched off ([`GpuOptions::no_timestamps`]).
    Disabled,
}

/// Environment switch: `0` turns GPU timestamp queries off ([`GpuOptions::no_timestamps`]).
pub const TIMESTAMPS_ENV: &str = "LUX_GPU_TIMESTAMPS";

/// How to pick an adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuOptions {
    /// Backends to try (`LUX_GPU_BACKENDS` overrides: `vulkan,gl,metal,dx12`).
    pub backends: wgpu::Backends,
    /// Accept software adapters (lavapipe, llvmpipe, WARP). On by default so CI runs GPU tests.
    pub allow_software: bool,
    /// Disable the GPU entirely (`--cpu` / `LUX_GPU=0`).
    pub disabled: bool,
    /// Treat the adapter as lacking `rgba16float` storage textures, so texel kernels use the
    /// packed-buffer + copy fallback (M1c-B1 §4.1; tests, `LUX_GPU_NO_STORAGE_TEXTURES=1`).
    pub no_storage_textures: bool,
    /// Do not time GPU work with timestamp queries even where the adapter supports them
    /// (`LUX_GPU_TIMESTAMPS=0`; `telemetry_frames` then reports GPU timing as disabled).
    pub no_timestamps: bool,
}

impl Default for GpuOptions {
    fn default() -> Self {
        Self {
            backends: wgpu::Backends::all(),
            allow_software: true,
            disabled: false,
            no_storage_textures: false,
            no_timestamps: false,
        }
    }
}

impl GpuOptions {
    /// Applies `LUX_GPU` and `LUX_GPU_BACKENDS` from the environment on top of `self`.
    #[must_use]
    pub fn with_env(mut self) -> Self {
        if let Some(v) = std::env::var_os(GPU_ENV) {
            let v = v.to_string_lossy().trim().to_ascii_lowercase();
            if matches!(v.as_str(), "0" | "off" | "false" | "cpu" | "no") {
                self.disabled = true;
            }
        }
        if let Some(v) = std::env::var_os(NO_STORAGE_TEXTURES_ENV) {
            let v = v.to_string_lossy().trim().to_ascii_lowercase();
            if matches!(v.as_str(), "1" | "on" | "true" | "yes") {
                self.no_storage_textures = true;
            }
        }
        if let Some(v) = std::env::var_os(TIMESTAMPS_ENV) {
            let v = v.to_string_lossy().trim().to_ascii_lowercase();
            if matches!(v.as_str(), "0" | "off" | "false" | "no") {
                self.no_timestamps = true;
            }
        }
        if let Some(v) = std::env::var_os(GPU_BACKENDS_ENV) {
            let parsed = wgpu::Backends::from_comma_list(&v.to_string_lossy());
            if !parsed.is_empty() {
                self.backends = parsed;
            }
        }
        self
    }
}

/// Why no device was created. The engine logs it and stays on the CPU backend.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum GpuInitError {
    /// Disabled by options.
    #[error("GPU disabled by configuration")]
    Disabled,
    /// No adapter matched.
    #[error("no suitable GPU adapter: {0}")]
    NoAdapter(String),
    /// `request_device` failed.
    #[error("request_device failed: {0}")]
    Device(String),
}

/// Posted by the device-lost callback; Control recompiles the show for the CPU backend
/// (01 §8.4). Render never blocks on it: it reads [`GpuContext::is_lost`] each tick and falls
/// back to the CPU program of the *current* epoch only after the recompile swaps in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceLostEvent {
    /// Epoch running when the loss was observed.
    pub epoch: Epoch,
    /// wgpu's reason text.
    pub reason: String,
}

/// State shared with the wgpu callbacks.
#[derive(Debug, Default)]
struct Shared {
    lost: AtomicBool,
    epoch: AtomicU64,
    lost_event: Mutex<Option<DeviceLostEvent>>,
    uncaptured: AtomicU64,
    last_uncaptured: Mutex<Option<String>>,
    /// Pipeline uses executed by [`super::warm::Warmup::run`].
    warmed: AtomicU64,
    /// Warm-up batches wgpu rejected (a warm-up bug; the pipelines stay valid).
    warm_failures: AtomicU64,
}

/// Shared device handles (Render submits, Compiler Workers create pipelines).
#[derive(Debug)]
pub struct GpuContext {
    /// Adapter (kept for info/limits).
    pub adapter: wgpu::Adapter,
    /// Device (`Send + Sync`).
    pub device: wgpu::Device,
    /// Queue.
    pub queue: wgpu::Queue,
    /// Adapter description for logs/diagnostics.
    pub info: wgpu::AdapterInfo,
    /// Capabilities as the compiler sees them.
    pub caps: GpuCaps,
    timestamps: GpuTimestamps,
    shared: Arc<Shared>,
    system: OnceLock<Result<Arc<SystemKernels>, GpuValidationError>>,
    /// Device-wide pipeline sets of other modules and crates by type ([`Self::pipelines`]).
    pipelines: Mutex<Vec<Arc<dyn Any + Send + Sync>>>,
}

/// Mapped views open across the process ([`with_mapped_view`]).
static MAPPED_VIEWS: AtomicU32 = AtomicU32::new(0);
/// Closers waiting for or holding the gate ([`MappedViews::close`]).
static MAPPED_VIEWS_CLOSED: AtomicU32 = AtomicU32::new(0);

/// Runs `f`, which opens a mapped view of a buffer (`get_mapped_range*`) and drops it before
/// returning, unless a device is being destroyed ([`GpuContext::simulate_loss`]): then `None`,
/// as for a failed map. Lock-free and allocation-free (RT-safe): two atomic increments.
pub(crate) fn with_mapped_view<T>(f: impl FnOnce() -> T) -> Option<T> {
    struct Open;
    impl Drop for Open {
        fn drop(&mut self) {
            MAPPED_VIEWS.fetch_sub(1, Ordering::SeqCst);
        }
    }
    // Dekker-style with `MappedViews::close` (both sides SeqCst): either this view sees the
    // closer and backs out, or the closer sees this view and waits for it.
    MAPPED_VIEWS.fetch_add(1, Ordering::SeqCst);
    let _open = Open;
    (MAPPED_VIEWS_CLOSED.load(Ordering::SeqCst) == 0).then(f)
}

/// The closed mapped-view gate: no view is open while it lives.
struct MappedViews;

impl MappedViews {
    /// Closes the gate and waits until the views already open are dropped (each is one
    /// bounded copy).
    fn close() -> Self {
        MAPPED_VIEWS_CLOSED.fetch_add(1, Ordering::SeqCst);
        while MAPPED_VIEWS.load(Ordering::SeqCst) != 0 {
            std::thread::yield_now();
        }
        Self
    }
}

impl Drop for MappedViews {
    fn drop(&mut self) {
        MAPPED_VIEWS_CLOSED.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Counters of the pipeline warm-up ([`super::warm`]) of one device.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct WarmStats {
    /// Pipeline uses executed off Render.
    pub warmed: u64,
    /// Warm-up batches wgpu rejected (expected 0; the pipelines stay valid, their first-use
    /// cost then lands in the first frame that records them).
    pub failures: u64,
}

/// The process's wgpu instances, one per backend set (in practice one: every
/// [`GpuOptions`] comes from the defaults plus the environment). Never dropped.
static INSTANCES: Mutex<Vec<(wgpu::Backends, wgpu::Instance)>> = Mutex::new(Vec::new());

/// Enumerates the adapters of the process-wide [`wgpu::Instance`] for `backends`, creating
/// that instance on first use.
///
/// **Why one instance per process, not one per [`GpuContext`].** The Vulkan loader keeps every
/// `VkInstance` of the process in one global list and walks *all* of them — every driver of
/// every instance, every device of every driver — to map a `VkDevice` back to its driver
/// (`loader_get_icd_and_device`). That walk runs on each `vkGetDeviceProcAddr` (hundreds per
/// `vkCreateDevice`) and each device-level terminator such as `vkSetDebugUtilsObjectNameEXT`
/// (wgpu labels every object in debug builds). In recent Vulkan loaders, the first
/// `vkEnumeratePhysicalDevices` of a new instance unloads every driver that reports no physical
/// device (`unload_drivers_without_physical_devices`; absent from 1.3.275, present in
/// 1.4.341): it frees those drivers' list entries and `dlclose`s their libraries while the entries are still linked into the global list,
/// holding `loader_lock` but not the `loader_global_instance_list_lock` the walk takes. A
/// thread that creates a fresh instance while another thread creates a device or names an
/// object therefore makes the walker read freed memory: SIGSEGV in
/// `loader_get_dispatch` ← `loader_get_icd_and_device`. Mesa packages install one manifest per
/// driver (lavapipe, radeon, intel, nouveau, virtio, …), so on a machine with one GPU all but
/// one driver are unloaded on each new instance (seen with Vulkan-Loader 1.4.341 + Mesa 26.2,
/// Ubuntu 26.04: parallel GPU tests crashed in 1 run in 5).
///
/// Creating the instance once and doing its first enumeration here, under [`INSTANCES`]'s
/// lock and before any device can exist on it, makes that unload happen exactly once per
/// process; later enumerations only see drivers that have devices, so they unload nothing.
/// (A second backend set would create a second `VkInstance`; nothing in the engine asks for
/// one, and it would still be created under this lock.) It also spares a device-loss
/// recovery reloading every driver.
fn with_shared_instance_adapters<R>(
    backends: wgpu::Backends,
    pick: impl FnOnce(Vec<wgpu::Adapter>) -> R,
) -> R {
    let mut instances = INSTANCES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Enumerate and pick under the lock: the loader's enumeration state of an instance is
    // never touched by two of our threads at once, and the adapters `pick` does not keep are
    // dropped here too. Dropping a GLES adapter makes its EGL context current, which fails
    // (`BadAccess`, a panic inside wgpu-hal) while another thread enumerates or drops one, e.g.
    // a GPU re-creation worker next to a second device's creation.
    if let Some((_, instance)) = instances.iter().find(|(b, _)| *b == backends) {
        return pick(pollster::block_on(instance.enumerate_adapters(backends)));
    }
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = backends;
    let instance = wgpu::Instance::new(desc);
    let adapters = pollster::block_on(instance.enumerate_adapters(backends));
    instances.push((backends, instance));
    pick(adapters)
}

/// The best adapter of `adapters` (rank, adapter) and the reasons the others were rejected.
/// The adapters not returned are dropped here (under the instance lock, see
/// [`with_shared_instance_adapters`]).
fn pick_adapter(
    adapters: Vec<wgpu::Adapter>,
    allow_software: bool,
) -> (Option<((u8, u8), wgpu::Adapter)>, Vec<String>) {
    let mut rejected = Vec::new();
    let mut best: Option<((u8, u8), wgpu::Adapter)> = None;
    for adapter in adapters {
        let info = adapter.get_info();
        let label = format!("{} ({:?}, {:?})", info.name, info.backend, info.device_type);
        if !adapter
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
        {
            rejected.push(format!("{label}: no compute shaders"));
            continue;
        }
        let software = looks_software(info.device_type, &info.name, &info.driver);
        let Some(mut rank) = adapter_rank(info.device_type, info.backend, allow_software) else {
            rejected.push(format!("{label}: software adapter not allowed"));
            continue;
        };
        if software {
            if !allow_software {
                rejected.push(format!("{label}: software adapter not allowed"));
                continue;
            }
            rank.0 = 4;
        }
        if best.as_ref().is_none_or(|(r, _)| rank < *r) {
            best = Some((rank, adapter));
        }
    }
    (best, rejected)
}

/// Rank of an adapter: lower is better. `None` = unusable.
fn adapter_rank(
    device_type: wgpu::DeviceType,
    backend: wgpu::Backend,
    allow_software: bool,
) -> Option<(u8, u8)> {
    let ty = match device_type {
        wgpu::DeviceType::DiscreteGpu => 0,
        wgpu::DeviceType::IntegratedGpu => 1,
        wgpu::DeviceType::VirtualGpu => 2,
        wgpu::DeviceType::Other => 3,
        wgpu::DeviceType::Cpu if allow_software => 4,
        wgpu::DeviceType::Cpu => return None,
    };
    let backend = match backend {
        wgpu::Backend::Vulkan | wgpu::Backend::Metal | wgpu::Backend::Dx12 => 0,
        wgpu::Backend::Gl => 1,
        _ => 2,
    };
    Some((ty, backend))
}

/// `true` for software rasterisers that some drivers report as `Other` rather than `Cpu`.
fn looks_software(device_type: wgpu::DeviceType, name: &str, driver: &str) -> bool {
    if device_type == wgpu::DeviceType::Cpu {
        return true;
    }
    let name = name.to_ascii_lowercase();
    let driver = driver.to_ascii_lowercase();
    ["llvmpipe", "lavapipe", "softpipe", "swiftshader", "warp"]
        .iter()
        .any(|s| name.contains(s) || driver.contains(s))
}

fn looks_virtual(device_type: wgpu::DeviceType, name: &str) -> bool {
    if device_type == wgpu::DeviceType::VirtualGpu {
        return true;
    }
    let name = name.to_ascii_lowercase();
    [
        "paravirtual",
        "virgl",
        "virtio",
        "svga",
        "vmware",
        "parallels",
    ]
    .iter()
    .any(|s| name.contains(s))
}

/// Builds the compiler's view of an adapter's limits.
fn caps_of(adapter: &wgpu::Adapter, limits: &wgpu::Limits, features: wgpu::Features) -> GpuCaps {
    let info = adapter.get_info();
    let rgba16_storage = adapter
        .get_texture_format_features(wgpu::TextureFormat::Rgba16Float)
        .allowed_usages
        .contains(wgpu::TextureUsages::STORAGE_BINDING);
    GpuCaps {
        max_storage_buffers_per_stage: limits.max_storage_buffers_per_shader_stage,
        max_storage_buffer_binding_size: limits.max_storage_buffer_binding_size,
        max_workgroup_size_x: limits.max_compute_workgroup_size_x,
        max_workgroups_per_dimension: limits.max_compute_workgroups_per_dimension,
        max_texture_dimension_2d: limits.max_texture_dimension_2d,
        storage_rgba16f: rgba16_storage,
        shader_f16: features.contains(wgpu::Features::SHADER_F16),
        software: looks_software(info.device_type, &info.name, &info.driver),
    }
}

impl GpuContext {
    /// Create a context (blocking; Control/startup only, never on Render).
    ///
    /// # Errors
    /// [`GpuInitError`].
    pub fn new(opts: &GpuOptions) -> Result<Arc<Self>, GpuInitError> {
        if opts.disabled {
            return Err(GpuInitError::Disabled);
        }
        let (best, rejected) = with_shared_instance_adapters(opts.backends, |adapters| {
            pick_adapter(adapters, opts.allow_software)
        });
        let Some((_, adapter)) = best else {
            let detail = if rejected.is_empty() {
                format!("no adapters found for backends {:?}", opts.backends)
            } else {
                rejected.join("; ")
            };
            return Err(GpuInitError::NoAdapter(detail));
        };

        let info = adapter.get_info();
        let limits = adapter.limits();
        // Timestamp queries time each kernel dispatch for `telemetry_frames` (01 §17.1,
        // M1c-C1 X5) where the adapter has them, unless switched off.
        let wanted = if opts.no_timestamps {
            wgpu::Features::SHADER_F16
        } else {
            wgpu::Features::SHADER_F16 | wgpu::Features::TIMESTAMP_QUERY
        };
        let features = adapter.features() & wanted;
        let device_desc = wgpu::DeviceDescriptor {
            label: Some("lux"),
            required_features: features,
            required_limits: limits.clone(),
            memory_hints: wgpu::MemoryHints::Performance,
            ..Default::default()
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&device_desc))
            .map_err(|e| GpuInitError::Device(e.to_string()))?;
        let mut caps = caps_of(&adapter, &device.limits(), device.features());
        caps.storage_rgba16f &= !opts.no_storage_textures;

        let shared = Arc::new(Shared::default());
        {
            let shared = Arc::clone(&shared);
            device.set_device_lost_callback(move |reason, message| {
                shared.lost.store(true, Ordering::Release);
                let ev = DeviceLostEvent {
                    epoch: Epoch(shared.epoch.load(Ordering::Relaxed)),
                    reason: format!("{reason:?}: {message}"),
                };
                // `try_lock`: the callback may run on Render (inside `poll`); never block there.
                // Losing the text is acceptable, the flag above is authoritative.
                if let Ok(mut slot) = shared.lost_event.try_lock() {
                    slot.get_or_insert(ev);
                }
            });
        }
        {
            let shared = Arc::clone(&shared);
            device.on_uncaptured_error(Arc::new(move |err: wgpu::Error| {
                shared.uncaptured.fetch_add(1, Ordering::Relaxed);
                if let Ok(mut slot) = shared.last_uncaptured.try_lock() {
                    *slot = Some(err.to_string());
                }
            }));
        }

        let timestamps = if device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            GpuTimestamps::Measured
        } else if opts.no_timestamps && adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY)
        {
            GpuTimestamps::Disabled
        } else {
            GpuTimestamps::Unsupported
        };
        Ok(Arc::new(Self {
            adapter,
            device,
            queue,
            info,
            caps,
            timestamps,
            shared,
            system: OnceLock::new(),
            pipelines: Mutex::new(Vec::new()),
        }))
    }

    /// Whether GPU work is timed with timestamp queries (`telemetry_frames`, 01 §17.1).
    #[must_use]
    pub fn timestamps(&self) -> GpuTimestamps {
        self.timestamps
    }

    /// Drops `value` — GPU resources the Render thread has retired (a replaced program, the
    /// GPU half of an old epoch) — on the calling thread, after the GPU has finished every
    /// submission made so far. Blocking (at most [`RETIRE_WAIT`]); Graveyard / Compiler /
    /// Control only, never Render.
    ///
    /// wgpu keeps each resource a submission uses alive until `maintain` triages that
    /// submission, and `maintain` runs inside `Queue::submit` and `Device::poll` on whichever
    /// thread calls them (wgpu-core 31, `Queue::submit` → `Device::maintain` →
    /// `LifetimeTracker::triage_submissions`). Dropping the last user handle while a frame that
    /// used the resource is still in flight therefore moves its destruction — driver calls
    /// that free buffers, bind groups and pipelines — into the Render thread's next submit,
    /// under wgpu's life-tracker lock. Waiting first triages those submissions *here*, while
    /// `value` still holds its own handles; the drop that follows then destroys the resources
    /// on this thread with no wgpu lock held. Returns `false` if the wait failed (timeout or
    /// lost device; `value` is dropped anyway).
    pub fn retire<T>(&self, value: T) -> bool {
        debug_assert!(
            !lux_core::rt::alloc::in_rt_section(),
            "GpuContext::retire blocks; never call it on an RT thread"
        );
        let waited = self
            .device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(RETIRE_WAIT),
            })
            .is_ok();
        drop(value);
        waited
    }

    /// `true` once the device-lost callback fired (Relaxed load, RT-safe).
    #[must_use]
    pub fn is_lost(&self) -> bool {
        self.shared.lost.load(Ordering::Relaxed)
    }

    /// Takes the pending [`DeviceLostEvent`] (Control). Returns a generic event if the flag is
    /// set but the callback could not record its text.
    #[must_use]
    pub fn take_lost_event(&self) -> Option<DeviceLostEvent> {
        if !self.shared.lost.load(Ordering::Acquire) {
            return None;
        }
        let taken = self
            .shared
            .lost_event
            .lock()
            .map_or(None, |mut slot| slot.take());
        Some(taken.unwrap_or_else(|| DeviceLostEvent {
            epoch: Epoch(self.shared.epoch.load(Ordering::Relaxed)),
            reason: "device lost".to_owned(),
        }))
    }

    /// Records the epoch Render is executing, so a loss reports it (Relaxed store, RT-safe).
    pub fn note_epoch(&self, epoch: Epoch) {
        self.shared.epoch.store(epoch.0, Ordering::Relaxed);
    }

    /// Errors wgpu reported outside any error scope since creation.
    #[must_use]
    pub fn uncaptured_errors(&self) -> u64 {
        self.shared.uncaptured.load(Ordering::Relaxed)
    }

    /// Text of the last uncaptured error (diagnostics).
    #[must_use]
    pub fn last_uncaptured_error(&self) -> Option<String> {
        self.shared
            .last_uncaptured
            .lock()
            .map_or(None, |slot| slot.clone())
    }

    /// Destroys the device as a loss simulation (tests, `doctor --simulate-gpu-loss`). The
    /// lost callback fires; every later GPU call is a no-op.
    pub fn simulate_loss(&self) {
        // `destroy` unmaps every mapped buffer and panics on one whose mapped view another
        // thread (Render copying a readback or staging an upload) holds at that moment: wait
        // those views out and keep new ones from opening until the device is gone (their
        // buffers are unmapped then, so a later view fails like any lost-device map).
        let _closed = MappedViews::close();
        self.device.destroy();
        // Destroy reports the loss on the next maintenance; poll once so it is observed now.
        let _ = self.device.poll(wgpu::PollType::Poll);
    }

    /// Built-in kernels of this device (sanitize), created on first use (Control / Worker;
    /// blocking the first time).
    ///
    /// # Errors
    /// [`GpuValidationError`] if the built-in pipelines failed to compile (then every GPU compile
    /// fails and the engine stays on the CPU backend).
    pub fn system_kernels(&self) -> Result<Arc<SystemKernels>, GpuValidationError> {
        self.system
            .get_or_init(|| {
                let k = SystemKernels::new(&self.device)?;
                // Executed once here (Compiler / Worker), never first on Render (§warm). A
                // failed warm-up is counted in `warm_stats` and leaves the kernels valid.
                let _ = k.warm(self);
                Ok(Arc::new(k))
            })
            .clone()
    }

    /// The device-wide pipeline set of type `T` (e.g. the mixer's kernels), created by `init`
    /// on first use and shared by every later caller (Control / Compiler / Worker; blocking
    /// the first time). A failed `init` is not stored: the next call tries again. Pipelines of
    /// a set are warmed by `init` ([`super::warm`]).
    ///
    /// # Errors
    /// What `init` returns.
    pub fn pipelines<T, E>(&self, init: impl FnOnce(&Self) -> Result<T, E>) -> Result<Arc<T>, E>
    where
        T: Any + Send + Sync,
    {
        let find = |sets: &[Arc<dyn Any + Send + Sync>]| {
            sets.iter().find_map(|s| Arc::clone(s).downcast::<T>().ok())
        };
        if let Some(set) = find(&self.lock_pipelines()) {
            return Ok(set);
        }
        // Created outside the lock (pipeline creation and warm-up block); a racing creator's
        // set wins and this one is dropped.
        let made = Arc::new(init(self)?);
        let mut sets = self.lock_pipelines();
        if let Some(set) = find(&sets) {
            return Ok(set);
        }
        sets.push(Arc::clone(&made) as Arc<dyn Any + Send + Sync>);
        Ok(made)
    }

    /// The device's submit thread ([`super::submit`]), spawned on first use (compile side;
    /// `None` if the thread cannot be spawned).
    #[must_use]
    pub fn submitter(&self) -> Option<Arc<super::Submitter>> {
        self.pipelines(|ctx| super::Submitter::spawn(ctx.device.clone(), ctx.queue.clone()))
            .ok()
    }

    fn lock_pipelines(&self) -> std::sync::MutexGuard<'_, Vec<Arc<dyn Any + Send + Sync>>> {
        // Pushes only: a panic while holding the lock leaves the list consistent.
        self.pipelines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Records a warm-up batch of `uses` pipeline uses (`ok`: executed; else rejected).
    pub(crate) fn note_warm(&self, uses: u32, ok: bool) {
        if ok {
            self.shared
                .warmed
                .fetch_add(u64::from(uses), Ordering::Relaxed);
        } else {
            self.shared.warm_failures.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Counters of the pipeline warm-up on this device (tests, `doctor`).
    #[must_use]
    pub fn warm_stats(&self) -> WarmStats {
        WarmStats {
            warmed: self.shared.warmed.load(Ordering::Relaxed),
            failures: self.shared.warm_failures.load(Ordering::Relaxed),
        }
    }

    /// Capabilities for a GPU-backend compile.
    #[must_use]
    pub fn engine_caps(&self, cpu_threads: u16, mem_budget: u64) -> EngineCaps {
        EngineCaps {
            backend: BackendKind::Gpu,
            gpu: Some(self.caps),
            cpu_threads,
            mem_budget,
        }
    }

    /// `true` for software rasterisers (lavapipe, llvmpipe, SwiftShader, WARP). Their queue
    /// submission serialises with shader compilation on other threads, so render-thread
    /// timing guarantees only hold for hardware adapters.
    #[must_use]
    pub fn is_software(&self) -> bool {
        looks_software(self.info.device_type, &self.info.name, &self.info.driver)
    }

    /// `true` for a virtualised adapter shared with a host (a VM's paravirtual GPU, e.g. the
    /// "Apple Paravirtual device" of macOS CI runners, virgl, VMware SVGA): its queue competes
    /// with the host and other guests, so driver-call latency is not under the engine's
    /// control. Real-time timing guarantees, like [`is_software`](Self::is_software), only
    /// hold for dedicated hardware.
    #[must_use]
    pub fn is_virtual(&self) -> bool {
        looks_virtual(self.info.device_type, &self.info.name)
    }

    /// One-line description for logs and `lux-engine doctor`.
    #[must_use]
    pub fn describe(&self) -> String {
        format!(
            "{} ({:?}, {:?}, driver {} {}){}",
            self.info.name,
            self.info.backend,
            self.info.device_type,
            self.info.driver,
            self.info.driver_info,
            if self.caps.software {
                " [software]"
            } else {
                ""
            }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranking_prefers_hardware_and_native_backends() {
        use wgpu::{Backend as B, DeviceType as T};
        let d = adapter_rank(T::DiscreteGpu, B::Vulkan, true);
        let i = adapter_rank(T::IntegratedGpu, B::Vulkan, true);
        let g = adapter_rank(T::IntegratedGpu, B::Gl, true);
        let c = adapter_rank(T::Cpu, B::Vulkan, true);
        assert!(d < i && i < g && g < c);
        assert_eq!(adapter_rank(T::Cpu, B::Vulkan, false), None);
        assert!(looks_software(T::Cpu, "anything", ""));
        assert!(looks_software(T::Other, "llvmpipe (LLVM 20)", ""));
        assert!(looks_software(T::IntegratedGpu, "x", "lavapipe"));
        assert!(!looks_software(T::DiscreteGpu, "rtx", "nvidia"));
        assert!(looks_virtual(T::IntegratedGpu, "Apple Paravirtual device"));
        assert!(looks_virtual(T::VirtualGpu, "anything"));
        assert!(!looks_virtual(T::IntegratedGpu, "Apple M2"));
    }

    #[test]
    fn disabled_options_never_touch_wgpu() {
        let opts = GpuOptions {
            disabled: true,
            ..GpuOptions::default()
        };
        assert!(matches!(
            GpuContext::new(&opts),
            Err(GpuInitError::Disabled)
        ));
    }
}
