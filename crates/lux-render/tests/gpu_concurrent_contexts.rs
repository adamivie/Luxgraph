//! Several GPU contexts created, used and dropped concurrently on different threads — what
//! parallel test threads, a device-loss recovery next to a running show, or two engines in one
//! process do.
//!
//! Regression test for a Vulkan-loader use-after-free (see `shared_instance_adapters` in
//! `lux_render::gpu::device`): with Vulkan-Loader 1.4.341 and several Mesa drivers installed,
//! creating a `VkInstance` per context let one thread's first `vkEnumeratePhysicalDevices`
//! free and `dlclose` the drivers that have no device while another thread's
//! `vkGetDeviceProcAddr` / `vkSetDebugUtilsObjectNameEXT` walked those same driver entries,
//! and the process died with SIGSEGV. Every thread here creates devices (hundreds of
//! `vkGetDeviceProcAddr`) and labelled objects (debug-utils names in debug builds) while the
//! others create and drop contexts, so the race window is hit within a few rounds when it
//! exists.
//!
//! Device tests start with `fresh_gpu_or_skip` (a loud skip, or a failure under
//! `LUX_REQUIRE_GPU=1`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Barrier;

use lux_render::gpu::testenv::fresh_gpu_or_skip;

const THREADS: usize = 4;
const ROUNDS: usize = 3;

const SHADER: &str = r"
@group(0) @binding(0) var<storage, read_write> data: array<u32>;

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x < arrayLength(&data) {
        data[id.x] = data[id.x] * 2u + id.x;
    }
}
";

/// Creates labelled objects on a fresh context, runs one dispatch, checks the result.
fn round(thread: usize, round: usize) -> bool {
    let Some(gpu) = fresh_gpu_or_skip("concurrent_contexts_create_use_and_drop_devices") else {
        return false;
    };
    let device = &gpu.device;
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("concurrent-contexts"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("concurrent-contexts"),
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: wgpu::PipelineCompilationOptions::default(),
        cache: None,
    });
    let n: u32 = 256;
    let init: Vec<u8> = (0..n)
        .flat_map(|i| (i + u32::try_from(thread * 1000 + round).unwrap()).to_le_bytes())
        .collect();
    let size = u64::from(n) * 4;
    let data = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("concurrent-contexts data"),
        size,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_SRC
            | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    gpu.queue.write_buffer(&data, 0, &init);
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("concurrent-contexts readback"),
        size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("concurrent-contexts"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: data.as_entire_binding(),
        }],
    });
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("concurrent-contexts"),
    });
    {
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("concurrent-contexts"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.dispatch_workgroups(n.div_ceil(64), 1, 1);
    }
    enc.copy_buffer_to_buffer(&data, 0, &readback, 0, size);
    gpu.queue.submit([enc.finish()]);
    let slice = readback.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.expect("map readback"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let got: Vec<u32> = slice
        .get_mapped_range()
        .expect("mapped range")
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect();
    for (i, (g, x)) in got.iter().zip(init.chunks_exact(4)).enumerate() {
        let x = u32::from_le_bytes(x.try_into().unwrap());
        let i = u32::try_from(i).unwrap();
        assert_eq!(*g, x * 2 + i, "thread {thread} round {round} element {i}");
    }
    true
}

#[test]
fn concurrent_contexts_create_use_and_drop_devices() {
    let start = Barrier::new(THREADS);
    let ran = std::thread::scope(|s| {
        let handles: Vec<_> = (0..THREADS)
            .map(|t| {
                let start = &start;
                s.spawn(move || {
                    start.wait();
                    (0..ROUNDS).filter(|&r| round(t, r)).count()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("GPU thread panicked"))
            .sum::<usize>()
    });
    // 0 = loud skip (no adapter, not required); otherwise every round ran.
    assert!(ran == 0 || ran == THREADS * ROUNDS, "{ran} rounds ran");
}
