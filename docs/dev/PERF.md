# Performance evidence: engine at 60 Hz, 3D preview at 60 fps

Two benchmarks produce the real-time evidence the M1 reports need:

* **`lux-engine bench`**: the live engine renders projects and generated show-scale rigs on
  the GPU backend at 60 Hz, paced exactly like `lux-engine run`, and is judged against the
  budget of the adapter class it got.
* **`pnpm e2e:gpu-perf`** (`apps/studio/tests/gpu-perf`): the Studio's 3D preview receives a
  1 M-pixel stream at 60 Hz in Chromium with GPU acceleration and records its frame rate and
  frame-time distribution.

Both write JSON (the evidence) and Markdown (the summary). CI runs them on a GPU runner in
`.github/workflows/gpu-perf.yml`; the results are in the job summary and the
`engine-bench-*` / `studio-gpu-perf-*` artifacts (kept 90 days). Numbers taken from those runs
are in M1d-VERIFICATION.md §C and M1c-C1-VERIFICATION.md §7.

## 1. Engine: `lux-engine bench`

```sh
cargo build --release -p lux-engine
target/release/lux-engine bench \
  --project examples/first-light --project examples/neon-garden \
  --rig 100000 --rig 250000 --rig 1000000 \
  --seconds 20 --warmup 3 --json bench.json --markdown bench.md
```

Always use a release build (the report says `DEBUG build: timings not meaningful`
otherwise). Linux needs a Vulkan driver; for a software run install lavapipe
(`mesa-vulkan-drivers`). Options:

| Option | Default | Meaning |
|---|---|---|
| `--project DIR` | | a project to run (repeatable) |
| `--rig PIXELS` | | a generated rig (repeatable, ≤ 4 M) |
| `--rig-content DIR` | `examples/neon-garden` | the project whose graphs, mixer and shaders the rigs play |
| `--seconds S` / `--warmup S` | 20 / 3 | measured window / warm-up per scenario |
| `--hz HZ` | 60 | render rate (overrides the project) |
| `--gpu MODE` | `require` | `require` fails without an adapter; `auto` falls back to the CPU backend |
| `--require-adapter CLASS` | | fail unless every scenario ran on one of these classes (repeatable) |
| `--no-node-timing` | off | measure without per-node CPU timing and GPU timestamp queries |
| `--arm` | off | arm output (rigs: DDP to 127.0.0.1); by default every frame is colour-processed and encoded, but not sent |
| `--keep-rigs` | off | keep the generated rig projects |

**What runs.** Each scenario starts the real engine (Control, the Render thread with RT
promotion and the absolute-grid pacer with its hybrid sleep, Output, Supervisor) with the
transport playing, keeps every `FrameStats` Render publishes, discards the warm-up and judges
the measured window. Node timing is on by default, as when the Studio's perf overlay is
open: the numbers include its overhead, and GPU frame times come from timestamp queries.

**The rigs.** `--rig N` copies `--rig-content` (default neon-garden: plasma, hue shift,
a linked subgraph, `fx.trails` feedback, blur, field→texture projection, two WGSL shader
nodes, an insert chain, a return bus with an insert, scoped tracks, and `gen.fire`) onto a generated stage: 128 × 128 matrices tagged `matrix` and 1 000-pixel lines
tagged `roofline` (about 1/16 of the pixels), exactly N pixels, every pixel patched to DDP so
the colour pass and output encode run for all of them. neon-garden's `gen.fire` is a CPU
node with a GPU lowering (`gpu/fire_pass.rs`: one invocation per strand and step, its heat in a
per-pixel state buffer); only its few control scalars are computed on the CPU, so the content
runs wholly on the GPU and the report lists no `I01-GPU-FALLBACK`. Before that lowering the
fire instance ran its whole frame on the CPU and uploaded it each tick (about 20 B/px, which
cost ~19 / 42 ms p50 / p99 of `controls` at 1 M px on macOS 15).

### Reading the report

Per scenario, for the measured window (and separately for the warm-up):

| Field | Meaning |
|---|---|
| `adapter` | what wgpu reports: name, backend, device type, vendor/device ids, driver, the whole `AdapterInfo`, timestamp support, limits |
| `class` | `hardware`, `virtual`, `software` or `cpu_backend` (below) |
| `show` | pixels, instances / GPU instances, output devices and bytes, GPU fallback diagnostics, compile errors |
| `deadlines` | grid deadlines in the window: ticks + deadlines skipped by a pacer resync |
| `missed` | `skipped` + `missed_slow_tick` (the tick took longer than a period) + `missed_late_wake` (lateness + tick > period with a tick shorter than a period: the OS woke the thread late). Frame *k* is due by the next deadline, as in the `gpu_rt` edit storm |
| `held` | ticks that presented the previous GPU frame (`FrameFlags::GPU_HELD`): the newest master download had not completed. Render never waits for the GPU (01 §8.4), so this is how a GPU slower than 60 Hz shows up |
| `gpu_behind` | ticks that submitted no GPU work because every master download was still in flight (backpressure, `FrameFlags::GPU_BEHIND`), or because the previous tick's command buffer had not reached the driver yet (the submit thread, below, was still inside `queue.submit`). Such a tick has nothing new to present, so it is also held |
| `fresh_fps` | `(ticks − held) / seconds`: the rate of new frames reaching the colour pass |
| `gpu_section_ms` | host wall time of the GPU tick's sections: `controls` (control parts, including those of GPU-lowered CPU nodes such as `gen.fire`; CPU partitions and CPU-fallback instances with their uploads), `poll` (the non-blocking `device.poll` that runs finished downloads' map callbacks and retires completed submissions, with the backpressure and completion checks), `encoder` (command-encoder creation), `record` (graphs, mixer, readback copies), `submit` (with the submit thread: the handoff of the finished command buffer; the thread's own `queue.submit` and polls are off the tick), `consume` (download consume and unpack, meters, taps), then three parts of `consume`: `consume.copy` (the copies out of the mapped staging buffers delivered that tick: the master, the GPU colour path's arena, the GPU-packed master preview), `consume.unmap`, `consume.unpack` (the master into the CPU master; master downloads only); the parts are zero on a tick that delivered no download |
| `slowest` | the window's five slowest ticks, each with its wake lateness, graphs and colour phases and GPU sections, and held / behind flags: a stall that sits in one section is a wait; one spread over every section of the tick (with a late wake before it) is the Render thread descheduled. The markdown lists them for scenarios whose tick exceeded the period |
| `gpu_dispatches`, `gpu_passes` | compute dispatches and passes recorded per tick (one compute pass holds every untimed dispatch; copies, clears and render passes add the rest) |
| `gpu_latency_2` | ticks that presented at 2 frames of readback latency (the rest at 1). The latency adapts: it rises to 2 when the frame of 1 tick ago had not completed, and relaxes to 1 after a streak of early completions |
| `gpu_done_age` | master downloads by the number of ticks between their submit and the first poll that saw them complete: `[1, 2, 3, ≥4]`. Ages above the latency in use are frames the GPU finished too late to present, which is what `held` counts; this field says how late |
| `tick_ms` | the whole Render tick on the CPU (swap, events, controls, GPU encoder recording + submit, colour pass, output encode, publish). `graphs_ms` and `color_ms` split out the graph/GPU and colour+encode phases |
| `wake_late_ms` | how late the pacer woke the thread |
| `gpu_ms` | timestamp-query span of a GPU frame (from a frame a few ticks back) |
| `gpu_nodes` | GPU time per node from the same timestamp queries, every pass of a node summed per frame (a node pass such as `gen.fire`'s sim / wind / colour dispatches; a kernel under its owner node), the eight costliest by p99 with their node type. The markdown lists them under "GPU time by node". Empty without timestamp queries or with `--no-node-timing` |
| `rt_violations` | allocations inside Render/Output RT sections |
| `frame_log_dropped` | frame stats lost before the bench collected them (must be 0, or a gap would be miscounted as a skip) |
| `checks` | every check with value, limit and verdict |

### Budgets

Budgets depend on the adapter class (`GpuContext::is_software` / `is_virtual`) and are never
relaxed for hardware. `P` is the frame period (16.667 ms at 60 Hz).

| Check | Hardware | Virtual (VM GPU) | Software | CPU backend |
|---|---|---|---|---|
| compile errors, RT allocations, node faults, frame stats lost | 0 | 0 | 0 | 0 |
| ≥ 90 % of the window's frames measured | yes | yes | yes | yes |
| device not lost; whole show on the GPU backend (no `W01-GPU-BUILD`) | yes | yes | yes | — |
| missed deadlines | 0 | ≤ 2 % | reported | reported |
| held GPU frames | 0 | ≤ 2 % | reported | — |
| Render tick p99 | ≤ 0.5 P (8.33 ms) | ≤ 0.5 P | reported | reported |
| Render tick max | ≤ P | ≤ P | reported | reported |
| GPU frame p99 (when measured) | ≤ 0.75 P (12.5 ms) | ≤ 0.75 P | reported | — |

Why these values:

* **Hardware** must meet every deadline with every frame fresh. The tick may use at most
  half the period at p99, leaving the rest to Output, Control and the OS, and never a whole
  period. A GPU frame must leave a quarter period for the download and the next submit.
* **Virtual** adapters (the "Apple Paravirtual device" of macOS VMs, virgl, VMware SVGA,
  `VirtualGpu`) are real GPUs behind a hypervisor whose queue is shared with the host:
  2 % of deadlines and frames may slip, the same allowance as the `gpu_rt` edit storm
  (`SHARED_ADAPTER_STALL_FRACTION`, M1d-VERIFICATION §5 item 6). Percentiles and the worst
  tick are held to the hardware values.
* **Software** adapters (lavapipe, llvmpipe, SwiftShader, WARP) execute the GPU work on the
  same CPU cores (lavapipe inside `vkQueueSubmit` on the Render thread), so their timing
  measures the host CPU, not a GPU: reported only, as in the `gpu_rt` policy. The structural
  checks still apply, so a software run proves the engine path works.
* The **CPU backend** is not what this benchmark is about: reported only, and
  `--require-adapter hardware --require-adapter virtual` (as in CI) fails it.

Exit status: 0 when every check of every scenario passed (and the adapter requirement held),
1 otherwise, 5 when a project cannot be loaded.

### What the hosted runners expose

* **macOS (`macos-15`, arm64, 3 CPUs)**: the GPU is the **Apple Paravirtual device** (Metal,
  `IntegratedGpu`, vendor/device 0, no timestamp queries), so it is classed `Virtual`. The
  GPU frame time cannot be measured there (`gpu_ms` is n/a); `gpu_done_age` stands in for it.
* **Windows (`windows-latest`)**: only the **Microsoft Basic Render Driver** (WARP, DX12,
  class `Software`) behind Hyper-V video. The bench probes it and records it as not measured.
* **Linux**: no GPU.

None of these is dedicated GPU hardware, so the **hardware** column above has never been
exercised in CI. The numbers taken so far are in M1d-VERIFICATION.md §C.

### Adapter profile (`bench --adapter-profile`, diagnostic)

Where an adapter has no timestamp queries, a GPU frame cannot be split into fixed cost and
bandwidth. `lux-engine bench --adapter-profile [--json F] [--markdown F]` measures the adapter
directly instead, host-timed from `queue.submit` to `on_submitted_work_done`, median of 41
rounds after 5 warm-up rounds per case:

* an empty one-workgroup dispatch recorded N = 1, 8, 32, 64 times: as N dispatches in one
  compute pass, as N one-dispatch passes in one command buffer, and as N one-dispatch submits.
  The least-squares slope over N is the **cost per dispatch, per pass and per submit**; the
  N = 1 time is the empty round trip;
* a buffer copy and a read + write kernel at 3, 12, 24 and 48 MB. The slope over size, with
  the read and the write both counted, is the **effective GB/s** (fixed cost excluded); each
  size's time is listed too;
* the host cost of `create_command_encoder` + `finish` with the queue idle.
* the host time to create and record a one-dispatch command buffer with k = 0, 1, 2, 4, 8
  large (48 MB read + write) kernels in flight: whether opening an encoder waits on queue
  backpressure (the engine tick's `encoder` section).

The GPU perf job runs it after the engine bench on the macOS and Windows runners and adds it
to the job summary and the `engine-bench-*` artifact (`adapter-profile.{json,md}`). It never
fails the job. It is how plan changes are weighed between dispatch count and bytes on the
runner.

### Local reference (software, not GPU evidence)

This container (4 cores, lavapipe = llvmpipe 20.1.2 on Vulkan, Mesa 25.2.8), release build,
20 s per scenario, 2026-12-09:

| Scenario | Pixels | Deadlines | Missed | Held | Fresh fps | Tick p50 / p99 / max (ms) | GPU p50 / p99 (ms) |
|---|---:|---:|---:|---:|---:|---|---|
| first-light | 812 | 1200 | 0 | 0 | 60.0 | 0.18 / 0.39 / 2.34 | 1.36 / 1.91 |
| neon-garden | 812 | 1200 | 0 | 0 | 60.0 | 0.81 / 1.20 / 1.90 | 8.92 / 10.65 |
| rig 100 k | 100 000 | 1197 | 1197 | 103 | 23.5 | 34.4 / 44.8 / 49.0 | 30.1 / 37.9 |
| rig 250 k | 250 000 | 1195 | 1195 | 41 | 12.6 | 65.8 / 96.0 / 96.3 | 57.1 / 82.0 |
| rig 1 M | 1 000 000 | 1174 | 1174 | 9 | 3.6 | 258 / 285 / 285 | 228 / 256 |

lavapipe holds 60 Hz on the demo projects and cannot render show scale in real time, as
expected of a CPU rasteriser on 4 cores. In an earlier run of the same build neon-garden had
20 held frames (GPU p99 22.6 ms): software timing varies with the host load. The colour pass
plus output encode (CPU, all pixels patched) took 1.9 ms at 100 k and 18.9 ms at 1 M on this
host's cores (`color_ms` p50); at 1 M pixels it alone exceeds the hardware tick budget on this
CPU, so show scale on hardware depends on the host CPU too, not only the GPU.

### GPU colour path (04 §5.10)

Above `color.gpu_threshold` encoded pixels (default 20 000; `LUX_COLOR_GPU_THRESHOLD`,
`max` disables) the colour pass, the power limiter and the per-IC byte packing run as compute
kernels after the mixer, and Render downloads the encoded arena instead of the f16 master. The
`colour` column then only copies the downloaded arena into the frame bus, and `consume` no
longer unpacks the master (it is downloaded only for master preview subscribers, overlays and
offline renders). All three rigs (100 k, 250 k, 1 M) use the GPU path. The default was 200 000 until the macOS runner's 100 k rig spent 2.75 / 5.41 ms (p50 / p99) of its tick in the CPU colour pass, against 0.02 ms at 250 k on the GPU path. On the GPU backend both paths download through the same ring, so the GPU path adds no latency.

**Mixer meters on the GPU.** Each strip meter, and the master pre/post meters, is a
two-stage reduction:
1. 256 workgroups each sum a strided share of the pixels.
2. One workgroup adds their partial sums.

Until this change each meter was one workgroup looping over every pixel, which runs on a
single GPU core. At 1 M pixels on lavapipe each such meter took about 8 ms, twice a full-frame
pass. The rig runs 7 of them per frame. On a real GPU the serial loop leaves almost every core
idle, so the gap is much wider. A strip that does not run also no longer clears its 12 MB frame
every tick, only once.

The metering is also fused into the passes that already read the pixels: a strip meter is
computed inside the composite that adds the strip to the mix (`composite_metered`, grid-strided
over the same 256 workgroups, then the one-workgroup finish), and the master pre / post meters
inside the epilogue (`epilogue_metered`: one pass reads the mix, meters it, applies the master
stage, meters the result through the f16 pack and writes it). A meter only runs alone when
nothing composites its candidate. At 1 M that removes 7 full-frame reads per tick. The frame
sanitize after each graph writes only the words it changes (in a clean frame, none), so it is a
read pass instead of a read-and-write pass.

Two more full-frame passes per graph are gone. A Field or PixelSignal that is already
materialized as a frame no longer goes through a `Rasterize` copy (24 MB at 1 M) before a
frame consumer or the graph output: the consumer reads it in place, as over a Direct edge. The
kernel that writes the program output right before its sanitize stores sanitized words itself
(`EmitCx::sanitize_out`; op for op the standalone pass, which the executor then skips). It
applies to 5 of the rig's 8 instances. Generated kernels saturate finite magnitudes above the
f16 range to ±65504 before packing, because WGSL leaves `pack2x16float` of them indeterminate.
On lavapipe the same value packed to inf in one shader and saturated in another, so without
this the fused and standalone sanitize disagreed, and both could differ from the CPU.
`tests/gpu_sanitize.rs` checks fused against standalone bit for bit on NaN, ±inf, values above
`FRAME_MAX` and the f16 range, negatives, ±0 and f16 subnormals.

**Scope masks folded, accumulators not cleared.** A scoped strip used to copy its playing
instance into a strip frame (24 B/px) and mask it in place (28 B/px) before its sends, meter
and composite read it. When nothing else reads that frame (no insert after the scope, the
strip's tap not subscribed, the strip active) the copy and the mask are skipped and the
readers apply the mask at load (`masked` kernel variants), through the same f16 round trip.
An accumulator's first composite reads it as transparent black instead of clearing it and
reading the zeros back (`fresh` variants, 24 B/px). On neon-garden's rigs that is three scoped
strips and two accumulators, about 200 MB per tick at 1 M. Both variants keep the compiler
from folding the round trip with an opaque zero (`u.n >> 31`): without it lavapipe kept the
unrounded f32 and the composite differed by one f16 ulp. `gpu_parity`'s
`kernel_variants_match_the_reference_path_bit_for_bit` compares output planes and meters
against the reference path (`MixerGpu::set_kernel_variants(false)`) for every blend mode,
solo, flash and inserts.

At 1 M one tick moved about 1.04 GB before these changes (traced on lavapipe, 73 dispatches).
That matches the runner's ~70 ms frame at its ~15 GB/s effective bandwidth. Removing the meter
reads, the three Rasterize copies and five sanitize passes takes about 260 MB off.

**Master preview packed on the GPU.** On the GPU backend the master `pixels` preview is
packed by a compute kernel in the streams' wire layout (`preview_pack`: sRGB `rgb8` or
`rgb565`, window and decimation, bit-exact against the CPU encoder) on the ticks a stream is
due, and Render downloads those 2–3 bytes per pixel instead of the f16 master (8 bytes per
pixel) that it would then unpack and the Preview thread convert. The Preview thread forwards
the bytes as is. With the GPU colour path on as well, a 1 M-pixel show with a Studio
attached then downloads only the arena (3–4 bytes per pixel for RGB / RGBW fixtures) and,
on the ticks a stream is due, the packed preview (2 bytes per pixel for the Studio's
`rgb565`): `consume.unpack` is 0 and `consume.copy` moves those bytes, not the master. The f32 master feeds the preview
instead (and is downloaded for it) when: the backend is the CPU; the device rejected the
kernel at compile; the open master streams do not all ask for the same layout, or ask for a
format the kernel does not produce (`rgbw8`, `rgb16f`). The run report counts which path
served each master frame (`preview.master_packed`, `preview.master_converted`); the
zero-alloc and `preview_pack_ws` tests assert the packed path serves an `rgb8` stream alone,
with no conversion and no allocation on Render or Output, and that mixed layouts fall back.

Local lavapipe, same container as above but under other load (absolute numbers are higher
than the reference table), release builds of the base commit (`ed94ee6`) and of this change,
two runs each, 20 s per scenario. p50 / p99 in ms:

| Rig | Build | Tick | submit | consume | colour |
|---|---|---|---|---|---|
| 250 k | before (run 1 / run 2) | 132.1 / 184.1 · 106.1 / 150.5 | 108.6 / 159.7 · 82.3 / 126.6 | 2.20 / 2.79 · 2.18 / 4.01 | 5.67 / 7.93 · 5.68 / 8.80 |
| 250 k | after (run 1 / run 2) | 91.8 / 114.1 · 105.2 / 130.6 | 76.8 / 98.5 · 88.7 / 114.9 | 0.11 / 0.21 · 0.11 / 0.20 | 0.10 / 0.19 · 0.09 / 0.27 |
| 1 M | before (run 1 / run 2) | 491.5 / 634.8 · 379.6 / 475.4 | 398.7 / 535.1 · 286.1 / 374.2 | 8.29 / 9.40 · 9.37 / 14.82 | 22.54 / 34.88 · 22.66 / 32.39 |
| 1 M | after (run 1 / run 2) | 335.3 / 374.1 · 319.3 / 414.3 | 266.4 / 301.1 · 252.1 / 349.1 | 0.49 / 2.91 · 0.48 / 0.76 | 0.48 / 0.89 · 0.48 / 0.92 |

On a software adapter the kernels execute inside `vkQueueSubmit` on the same cores, so the
work moves into `submit` rather than disappearing; the CPU-side colour and consume cost
(31–47 ms p99 at 1 M) drops to about 1–4 ms. On the macOS-15 runner's paravirtual GPU
(`engine bench (macos-15)` of PR #21) the colour section went from 23.4 / 36.8 ms to
0.20 / 0.86 ms at 1 M and consume from 4.2 / 10.2 ms to 0.12 / 0.88 ms; that job fails on
the base branch as well (held frames / missed deadlines on the shared virtual GPU), which this
change does not address.

Parity: `crates/lux-engine/tests/gpu_color_parity.rs` (CI `gpu` job) compares the GPU and CPU
output bytes for every layout, depth, profile and limiter configuration; on lavapipe no code
differs (04 §5.10 allows ±1 code on ≤ 0.1 % of channels).

## 2. Studio: `pnpm e2e:gpu-perf`

```sh
pnpm install
pnpm -C apps/studio exec playwright install chromium
LUX_GPU_PERF_HEADED=1 pnpm -C apps/studio e2e:gpu-perf
```

The spec (`apps/studio/tests/gpu-perf/stage-1m.spec.ts`, config
`apps/studio/playwright.gpu-perf.config.ts`) builds the Studio, serves it with
`vite preview`, and opens `/__perf/stage` against the 1 M-pixel LXB1 fixture
(`tests/e2e/fixtures/perfStreamServer.ts`: rgb565, delta + LZ4, 60 Hz), through the real
net worker → decode worker → viewport worker path. Two scenarios:

* `stream`: the viewport draws when a frame arrives (the operator's view);
* `orbit` (`?orbit=1`): the camera orbits continuously, so it draws on every display frame;
  this is the renderer's own rate at 1 M points, not the stream's delivery rate.

Environment:

| Variable | Default | Meaning |
|---|---|---|
| `LUX_GPU_PERF_HEADED` | headless | `1` runs headed (composited and vsynced like a real window). Headless uses the full Chromium in new headless mode (`channel: 'chromium'`), never the SwiftShader headless shell |
| `LUX_GPU_PERF_SECONDS` / `LUX_GPU_PERF_WARMUP` | 20 / 5 | measured window / warm-up |
| `LUX_GPU_PERF_REQUIRE_HARDWARE` | off | `1` fails unless the WebGL renderer is a hardware GPU |
| `LUX_GPU_PERF_PRESENTATION` | `report` | `gate` makes the presentation checks blocking (only on a display that can present 60 Hz) |
| `LUX_GPU_PERF_DISPLAY_MS` | 10000 | idle-page display baseline window |
| `LUX_GPU_PERF_OUT` | `apps/studio/test-results/gpu-perf` | where `stage-1m-{stream,orbit}.{json,md}` go |
| `PW_CHROMIUM_PATH` | | use a preinstalled Chromium/Chrome |

Chromium gets `--ignore-gpu-blocklist --enable-gpu-rasterization --enable-unsafe-webgpu`
(and `--use-angle=metal` on macOS). Flags are not trusted: the spec reads the unmasked WebGL
renderer string and the WebGPU adapter info and classifies the run as software when the
renderer is SwiftShader, llvmpipe/lavapipe, softpipe, WARP, "basic render" or "software".
Any other renderer counts as a GPU; `gpuClass` says whether it is `virtual` (a paravirtual,
virgl, virtio, VMware SVGA or Parallels renderer, as the engine's `GpuContext::is_virtual`)
or `hardware`. `LUX_GPU_PERF_REQUIRE_HARDWARE=1` fails software renderers only, so the macOS
runner's "Apple Paravirtual device" passes it and is reported as `virtual`.

**Report fields**: `gpu` (WebGL vendor/renderer, WebGPU adapter), `viewportBackend`
(`webgpu` or `webgl2`), `display` (main-thread rAF on an idle page for 10 s before the harness loads: `hz` and
`periodMs` from a vsync-count fit — each interval counted as the whole number of vsyncs it
spans, rounded against the median, and the period taken as the total time over the total
count, so neither the frames a hosted runner's compositor drops (which pull a mean down) nor
the ~100 µs rounding of `performance.now()` (which makes the median read 16.7 or 17.1 ms)
bias it; `medianHz`; `missedFraction`, the intervals spanning more than one vsync; and
`jitterMs`, each interval's distance from its fitted vsync multiple), `loadedMainThreadRaf` (the same under the 1 M-pixel load, recorded only), `draws`
(count, fps and the draw-to-draw interval distribution from the viewport worker), `present`
(colour frames received by the viewport, drawn, coalesced; the arrival-to-draw latency
distribution; frames superseded after waiting longer than 1.25 display periods), `stream` (fixture wire rate,
decoded frames/s, decode ms), `viewport` (CPU, GPU timer-query and upload ms of the last
window), `app` (per-frame distributions of viewport frame work, GPU time and decode → draw;
`gpuPhasesMs`, the GPU time split into the bulbs pass, bloom, and composite + grid +
overlays, each from its own timer query; `bulbDraws`, how many frames drew the bulbs as
point sprites and how many as instanced quads (and how many of the sprite frames read
position / colour as vertex attributes); `bulbSplitMs`, measured after the window
and not gated: the bulb pass with every bulb drawn as a 1-pixel sprite, which leaves its
vertex work and primitive setup, against the normal pass, in alternating 1.5 s legs so a
change of host load hits both alike, which locates the pass's cost in vertices or
fragments),
`mainThreadLagMs` (16 ms timer lateness over the window), `checks` (blocking), `presentation`
(`status` gated / skipped, `environmentCappedHz`, the idle baseline, its checks).

**Host contention.** The markdown states it for every window, not gated: bloom is the same
few draws every frame and the viewport's frame work the same CPU work, so their spread
shows load from outside the app. On the macOS runner the quiet runs measured a bloom p95 /
p50 of 1.3–1.4 and a frame-work p50 of 0.22–0.24 ms; the runs that failed the GPU-time
budget on unchanged renderer code measured 4.5–12 and 0.29–0.38 ms, with bloom maxima of
31–60 ms on a 0.45 ms pass: timer queries on the paravirtual GPU include time it spends on
other work. Every one of those runs, passing or failing, overlapped 4–5 other macOS jobs of
this repository, so repository overlap alone does not explain a failure (M1c-C1-VERIFICATION
§7). The indicator is diagnostic only: it never excuses, skips or retries a failed check.

**Quiet-host wait.** Our own macOS jobs still add to that load, so each measuring step of
`gpu-perf.yml` (the engine bench, the 3D preview, the combined live run) is preceded by
`.github/scripts/macos_quiet.py wait`. With `actions: read` it polls the Actions API until no
other job of this repository runs on a macOS runner, and none is queued in another workflow
(CI and the desktop bundles queue their macOS jobs minutes after a push: a host that is quiet
only because they have not started is not quiet for a measurement), for at most 90 min. The
first cap, 30 min, timed out on a busy branch with CI's `test (macos-latest)` and the
universal bundle of a newer commit still running: a commit's macOS CI and bundle jobs take
30–70 min from push to the last one finishing, queueing included, so the cap now covers a
whole CI run. Waiters are ordered by start time: a job ignores waiters that started after
it (and this workflow's queued jobs, which are later waiters), so two waiting runs do not
wait for each other. On timeout it measures anyway, with the same budgets, and records
that it timed out. After the step, `overlap` lists every macOS job of this repository that
ran during the measurement window (`quiet.md`, `quiet-*.json` in the report and job summary).
A run blocked by its concurrency group has status `pending`, not `queued`, and counts as
queued: the 3D preview run of 3710830 started measuring while the CI run of a newer push was
pending, and that run's four macOS jobs then overlapped the whole measurement (bloom p95 / p50
1.83, bloom and composite maxima of 20–21 ms). The wait cannot see a run created after its
last poll either, so every other macOS job of this repository (CI's clippy, test,
zero-alloc, studio and desktop, the desktop bundle) starts with `macos_quiet.py yield`: it
waits, for at most 30 min, while a gpu-perf job is measuring (in progress, its quiet wait
completed). A measuring job never waits for a yielding one and a yielding job never waits for
one still in its quiet wait, so neither can wait for the other.
`overlap` counts a job from the end of its yield step: a job that yielded through the whole
window was idle, polling the API, and is not listed.

**Host-speed reference.** Repository jobs are not the only load: the 3D preview of a320cb1
had no repository job active in its window and still measured bloom p95 / p50 of 3.4–4.6,
while the engine bench of the same run found 812-pixel frames completing 2–4 ticks late.
Every measuring job therefore runs `.github/scripts/host_speed.sh` (the adapter profile's
kernel and copy GB/s, empty submit round trip, per-pass and per-submit cost) right before
and right after its measurement and prints it next to the results (`host-speed.md`). It is
evidence of the host's speed for that run, never an input: no budget is normalised, scaled
or relaxed with it.

**GPU frame split profile.** `LUX_GPU_SPLIT_PROFILE=1` makes every GPU tick submit an empty
command buffer, then each graph instance, the mixer (inserts and master epilogue included)
and the GPU colour path as separate command buffers, waiting for each, and logs the median
/ p90 host time per segment with its dispatch count every 240 ticks (`gpu split profile`).
It attributes the GPU frame on adapters without timestamp queries; subtract `empty`. The
engine job runs it after the bench as a diagnostic step (`split.md`); its scenarios are not
measurements.
There is no repository-wide concurrency group instead: GitHub cancels a pending job when a
newer one joins the same group, which would cancel other branches' runs. Neither lever retries
a measurement or picks the best of several; load from other tenants of the host stays
visible through the contention indicator.

**Two groups of checks.** A browser can only show frames as fast as the display it presents
to. On a hosted CI VM that display is virtual. The macOS runner's idle-page baseline (an
empty page, nothing of LuxGraph loaded) has been measured at 58.1–60.0 Hz (vsync-count fit),
with a median as low as 52.9 Hz and 24–31 % of rAF intervals spanning more than one vsync.
A presentation-rate gate there can never be reliably green, and its result says nothing
about LuxGraph. So the spec separates what the app controls from what the display allows:

*App* — blocking on a hardware GPU, against the 16.7 ms frame of 60 Hz:

| Check | Limit |
|---|---|
| viewport frame work (the worker's rAF callback: colour upload, camera, draw submission) | p95 ≤ 8.3 ms (½ frame), p99 ≤ 16.7 ms |
| GPU time per frame (`EXT_disjoint_timer_query_webgl2`, WebGPU timestamp queries; every frame whose query resolves) | p95 ≤ 12.5 ms (¾ frame, the engine's GPU rule), p99 ≤ 16.7 ms; failing when the timer is unavailable |
| decode → draw (decode start → arrival in the viewport worker, plus the callback that draws it; the wait for the display's next frame is excluded) | p95 and p99 ≤ 16.7 ms |
| decoded frames/s | ≥ 55 |
| main-thread lag p95 | ≤ 12 ms (07 §23.2) |
| decode per frame | ≤ 8 ms (07 §27.8) |
| colour upload per frame | ≤ 4 ms |

Decoded frames/s can only reach what the stream sends: the report puts the wire rate next to
it. The fixture sends on a fixed 60 Hz grid like the engine (frame k due at start + k·P; a late
tick sends one frame and skips the missed ones). It used `setInterval`, whose period restarts
after each late callback; on a loaded macOS runner (c53aa0e) that sent 54.9 frames/s, and
the page decoded 54.7 of them at 3.1 ms each — decode was not the limit (~19 % of one core
at 60 frames/s against the 8 ms budget), the sender was.

Frame work is CPU time in the callback. WebGL work that a driver defers past the callback is
counted by the GPU timer or, when it blocks the worker, by decode → draw: a frame that arrives
while the worker is busy waits in its message queue, and that wait is part of the hand-off.

*Presentation* — always measured and reported. Blocking only with
`LUX_GPU_PERF_PRESENTATION=gate`, on a display that can present 60 Hz:

| Check | Limit |
|---|---|
| display refresh (vsync-count fit of idle-page rAF, 10 s, before the harness loads) | ≥ 59 Hz |
| orbit: draw rate | ≥ 57 fps (95 % of 60) |
| orbit: draw interval p95 | ≤ 20 ms (1.2 frames) |
| stream: arrival → draw latency | p95 ≤ 1.25 display periods, p99 ≤ 2 display periods |
| stream: frames superseded after waiting > 1.25 display periods | ≤ 1 % of frames received |

Without the gate, the report says "environment-capped at X Hz" next to the idle-page
baseline (refresh fit, median, fraction of skipped vsyncs, timestamp jitter). It lists each
presentation check as "would pass" or "below the gate", and marks the gate **skipped**,
never passed. In CI the gate is the `studio-presentation` job. It runs on a self-hosted
runner labelled `gpu-display` once the repository variable `LUX_GPU_DISPLAY_RUNNER` is
`true`; until then the job is skipped. On the reference laptop (or any machine with a real
60 Hz display), close other applications, keep the window visible on the built-in display,
and run:

```sh
LUX_GPU_PERF_HEADED=1 LUX_GPU_PERF_REQUIRE_HARDWARE=1 LUX_GPU_PERF_PRESENTATION=gate \
  LUX_GPU_PERF_OUT=gpu-perf-laptop pnpm -C apps/studio e2e:gpu-perf
```

Then attach `gpu-perf-laptop/` to the verification record.

**The bulb pass (WebGL2).** At 1 M pixels the bulbs pass is most of the viewport's GPU time.
It draws one point sprite per bulb (`drawArrays(POINTS)`, one vertex each) instead of an
instanced 4-vertex quad, a quarter of the vertex work. The sprite path is used only when the
largest sprite on screen fits the device's `ALIASED_POINT_SIZE_RANGE`. That bound is
conservative: the nearest point of each emitter's bounding box, through its transform,
gives the largest projected radius. A viewport guard band (clip xy scaled down, viewport
grown by the sprite size) keeps sprites whose centre is off screen from being clipped.
Otherwise the pass falls back to quads. Both paths take the sprite's UV from `gl_FragCoord`
against the projected centre, so they render identical pixels. `bulbDraws` in the report
says which path ran. On the macOS runner's Apple Paravirtual device this took the 1 M-pixel
stream's GPU time per frame from p95 15.2 / p99 23.2 ms (quads) to p95 10.9 / p99 13.3 ms
(M1c-C1-VERIFICATION §7).

Sprites read the bulb's world position as a vertex attribute, from a static buffer uploaded
once with the geometry, instead of a texel fetch. The radius is one uniform. Colour comes:
- **rgbw8:** as a vertex attribute, as the wire's bytes (4 per pixel, no repacking in JS);
- **rgb565 and rgb8:** from their native textures (the wire's bytes again). ANGLE's Metal
  backend converts any vertex buffer whose stride is not a multiple of 4 bytes on every upload,
  so a 2- or 3-byte colour attribute costs more than it saves. 3a14dfd used them, and its split
  on the macOS runner showed no gain.

The vertex stage decodes sRGB with the closed-form curve (pow()). cd48be1 tried exact 5-, 6-
and 8-bit lookup tables held as uniforms instead; indexing a uniform array by a per-vertex value
is divergent constant-memory access, which Apple GPUs serialise, and the runner's split got
slower (normal p50 / p95 8.21 / 10.26 ms orbit, 9.24 / 12.77 ms stream, against 7.09 / 8.03 and
7.45 / 10.82 on 3a14dfd), so the tables are gone. Emitters with a live transform and the quad
fallback read positions from the tables, and so do strides above WebGL's 255 bytes (heavy
decimation). `bulbDraws.attrPos` / `attrCol` count the frames that took each attribute.

The colour table is one texture with immutable storage. Each frame rewrites it in place with
`texSubImage2D` of the wire bytes in their native format (`RGB565` / `RGB8` / `RGBA8`), so
nothing is converted on the way in. d7388fa tried a pair of textures written alternately, so
that an upload never targets a texture a draw may still read. On the runner that made streamed
frames slower: GPU p95 / p99 21.80 / 34.48 ms against 13.26 / 21.41 on cd48be1, with spikes in
every pass. Orbit, which uploads nothing, was unaffected, and the CPU upload stayed at 0.00 ms.
It was reverted.

Locally in this container Chrome 158 renders with SwiftShader (correctly reported as
software): 1 M points draw at 0.7–0.8 fps, decoded frames still arrive, nothing fails.

## 3. CI (`.github/workflows/gpu-perf.yml`)

Runs on `workflow_dispatch`, pushes to `main` and pull requests touching the engine,
render, stage, output, examples or the Studio's preview path.

* `engine bench (macos-15)`: release build, then the five scenarios above with
  `--require-adapter hardware --require-adapter virtual`, so a software or CPU fallback
  fails. The host step records `system_profiler SPDisplaysDataType` and the CPU.
* `engine bench (windows-latest)`: probes the adapter with a 2 s first-light run and runs the
  full bench only if the adapter is hardware or virtual; otherwise the summary records what
  the runner exposed. Linux runners have no GPU and are not used.
* `studio 3D preview (macos-15)`: headed Chromium, `LUX_GPU_PERF_REQUIRE_HARDWARE=1`. It runs
  after the engine bench, never beside it. Hosted macOS VMs share a host and its GPU, and
  measurements taken during the bench's release build were 30–40 % slower on the CPU side
  and had inflated GPU timer spans (M1c-C1-VERIFICATION §7). The
  app checks are blocking. Presentation is reported as environment-capped, with a notice
  that its gate was skipped.
* `studio 3D preview presentation (hardware display)`: the same spec with
  `LUX_GPU_PERF_PRESENTATION=gate`, on a self-hosted `gpu-display` runner. It runs only when
  the repository variable `LUX_GPU_DISPLAY_RUNNER` is `true` and is skipped otherwise.
  No such runner exists yet.

* `studio 3D preview + engine, 1 M-pixel rig (macos-15)`: the `live` scenario (§4). It runs
  after the studio job, with the bench job's release binary, so nothing builds beside it.
  Blocking.

Artifacts: `engine-bench-<os>/` (`host.md`, `probe.json`, `bench.json`, `bench.md`),
`studio-gpu-perf-macos-15/` (`stage-1m-*.json`, `stage-1m-*.md`) and
`studio-gpu-perf-live-macos-15/` (`stage-1m-live.json`, `stage-1m-live.md`).

## 4. The app on one machine: engine and 3D preview together (`live`)

The two benchmarks above each run alone. In the app, the engine and the Studio share one
machine and one GPU. The engine renders the show, with the colour pass on the GPU once #21
lands; the browser draws the 1 M-point preview; both submit to the same queue. The `live`
scenario measures that configuration and gates it on both sides' budgets:

```sh
cargo build --release -p lux-engine
pnpm -C apps/studio build
LUX_GPU_PERF_LIVE=1 LUX_GPU_PERF_HEADED=1 LUX_GPU_PERF_REQUIRE_HARDWARE=1 \
  pnpm -C apps/studio e2e:gpu-perf
```

* The spec starts `lux-engine bench --serve --rig 1000000` (`LUX_ENGINE_BIN`, default
  `target/release/lux-engine`). The bench generates the 1 M-pixel rig (§1, neon-garden's
  content), renders it at 60 Hz with `--gpu require`, and serves the API and this Studio
  build on loopback. It mints a viewer token in a token file of its own and prints
  `LUX-BENCH {"event":"serving",…}` with the URL, the token and the pixel count.
* The page is `/__perf/stage` on the engine's origin. It streams the engine's master
  `pixels` tap through the app's real path (net worker, decode worker, viewport worker),
  rgb565, delta + LZ4, at 60 Hz, onto a synthetic stage with the engine's pixel count.
* The bench's warm-up starts when the preview streams. It announces `measuring` when its
  window starts; the spec measures the browser inside that window, and the bench prints
  `done` at the end.
* **Blocking.**
  * The preview's app checks, as §2.
  * Every check of the engine's scenario, prefixed `engine:`: missed deadlines, held GPU
    frames, Render tick p99 and max under the adapter class's budget (§1), RT allocations,
    node faults, device loss, whole show on the GPU.
  * The engine's adapter class must be hardware or virtual.
  * The preview must have been attached for the whole window ("Studio preview streaming
    through the window").
  * The stage has exactly 1 M pixels.
* **Not gated.** Presentation, as §2. The markdown has the engine's numbers next to the
  preview's (deadlines, held, GPU behind, tick distribution, colour pass, completion ages).

Render copies the master into the preview bus only as often as the fastest master
`pixels` stream sends (`PreviewTaps::master_due`): every other tick for the app's 30 Hz
stream of a 60 Hz show, every 4th at 15 Hz. The `live` page streams at 60 Hz, so it takes
every master: the gate measures the heaviest preview the API allows at the show rate, not
the app's default.

`lux-engine bench --serve` works with any one scenario: `--port`, `--studio-dir` and
`--viewer-timeout` (default 180 s; without a viewer the scenario fails).
