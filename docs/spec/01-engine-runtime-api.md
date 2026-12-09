# 01 — Engine Runtime & API

> **Status:** v0.2 draft, reconciled with `ERRATA-review-1.md` (normative; it overrides this file wherever they conflict). **Depends on:** `00-architecture.md` (the spine). **Crates owned:** `lux-core` (time, ids, errors, RT primitives, `SourceTag`), `lux-model` (Document, Command, undo), `lux-api` (protocol, servers), `lux-engine` (binary, wiring, supervisor). Part of `lux-graph`/`lux-render` (the compile coordinator, show swap and node-state carry-over protocol) is specified here; the content of graph programs belongs to `02`. Transport state is owned by `06` (`lux-show::transport`, ERRATA E1).
>
> This spec defines **how the engine runs**: its threads, clocks, state ownership, the edit → compile → swap pipeline, the external control surface (WebSocket, REST, OSC, MCP), and the safety net (watchdog, blackout, safe mode, crash recovery). Subsystem specs 02–06 plug their *content* (graph programs, PixelTable, output plans, mixer programs, arrangement) into the frameworks defined here.

---

## Table of contents

1. Goals, non-goals, terminology
2. Process model and lifecycle
3. Threads, priorities and scheduling per OS
4. Clock and timing
5. State model: Document, ControlState, live ops
6. Commands, validation, undo/redo
7. Compilation: Document → CompiledShow, dirty tracking, swap, carry-over
8. Render and output thread contracts (frame handoff)
9. Lock-free channel inventory
10. Control protocol (WebSocket JSON-RPC + patches + binary streams)
11. REST/HTTP
12. OSC address tree
13. MCP server surface (protocol level)
14. Multi-client concurrency and conflict policy
15. Security model and auth
16. Watchdog, panic/blackout, safe mode, crash recovery, autosave interplay
17. Telemetry and profiling
18. Configuration and CLI
19. Zero-allocation and RT-safety enforcement
20. Plugin loading boundaries
21. Error model
22. Live-show edge cases and failure modes
23. Testing strategy
24. Milestone breakdown
25. Interfaces with other subsystems
26. Spine changes (folded into spine)
27. Open questions

---

## 1. Goals, non-goals, terminology

### 1.1 Goals

| # | Goal | Measured by |
|---|---|---|
| G1 | The RT path (Render, Output, Audio analysis) never blocks or allocates in steady state | Alloc-guard CI test (§19), lock audit, p99 pacing jitter < 1 ms |
| G2 | Any edit reaches the wire within 2 frames and never drops a frame | Integration test: edit → packet observed in virtual receiver ≤ 2 periods |
| G3 | Every capability is reachable by API; the UI has no private channel | Studio only uses `lux-api` protocol; protocol coverage test |
| G4 | The show survives UI crash, client misbehaviour, node failure, render thread panic, GPU loss | Chaos tests (§23.6) |
| G5 | One addressing scheme (`ParamPath`) for UI, OSC, MIDI, MCP, automation | OSC tree and MCP tools generated from the same registry |
| G6 | Deterministic, testable: an engine can run on a virtual clock and render N frames offline | `lux-engine render-frames` golden tests |

### 1.2 Non-goals (for this spec)

* Byte-level protocol encoders (04), graph type checking (02), mixer semantics (05), file format and migrations (06), UI behaviour (07), AI behaviour (08).
* Multi-engine clustering (M6). Here we only keep the clock and ID design compatible with it.
* Native (dylib) plugins. Rejected for v1 (§20).

### 1.3 Terminology

| Term | Meaning |
|---|---|
| **Document** | Persistent, undoable project state. Owned by the Control thread. |
| **Command** | A typed, validated mutation of the Document. Produces an inverse and a `DirtySet`. Only commands create undo entries. |
| **LiveOp** | A non-document operation: set a live parameter value, launch a clip, transport play, blackout. Never creates undo entries. Routed to Render as `ControlEvent`s. |
| **ControlState** | Ephemeral real-time state (live parameter values, playing clips, transport position, modulator phases). Single writer: the Render thread. |
| **CompiledShow** | Immutable, preallocated program derived from a Document revision. Read by Render and Output. |
| **Epoch** | Monotonic `u64` identifying a published CompiledShow. |
| **DocRev** | Monotonic `u64` revision of the Document; incremented per applied command batch. |
| **Slot** | Dense `u32` index of a live parameter in a CompiledShow's `ParamTable`. |
| **Tick** | One iteration of the Render loop; produces one `FrameOut`. |
| **Period (P)** | Render period, `1 / render_hz`. 16.667 ms at 60 Hz. |
| **Client** | Any API peer: Studio, a remote browser, an MCP agent, a script. |
| **Gesture** | A bracketed continuous interaction (fader drag, node drag) that coalesces into at most one undo entry. |

---

## 2. Process model and lifecycle

### 2.1 Processes

| Process | Owner | Lifetime |
|---|---|---|
| `lux-engine` | this spec | Long-lived. Survives UI crashes. In desktop mode it is spawned by Studio as a sidecar but **detached** (new process group / session) so a UI crash does not kill it. |
| `lux-studio` | 07 | Client. On start it discovers a running engine via the runtime file (§2.3) or spawns one. |
| `lux-engine mcp` (stdio bridge) | §13 | Short-lived. Spawned by an MCP host (e.g. a desktop agent). Bridges stdio JSON-RPC to the engine's `/mcp` endpoint. Holds no state. |

### 2.2 Engine lifecycle state machine

```
             ┌──────────┐
             │ Booting  │  parse CLI/config, init logging, crash-loop check (§16.5)
             └────┬─────┘
       crash loop │ detected / --safe-mode
         ┌────────┴────────┐
         ▼                 ▼
   ┌───────────┐     ┌───────────┐
   │ SafeBoot  │     │ NormalBoot│  spawn threads, init GPU (or CPU), open devices
   └─────┬─────┘     └─────┬─────┘
         └────────┬────────┘
                  ▼
           ┌─────────────┐   load project (or recover) → migrate → Document → compile → swap
           │ Loading     │───────────────┐ load failed
           └──────┬──────┘               ▼
                  ▼               ┌─────────────┐
           ┌─────────────┐        │ Idle(empty) │  running with empty Document; API up
           │ Running     │◄───────┴─────────────┘
           │ {armed, bo} │   project.open → Loading (old show keeps running until swap)
           └──────┬──────┘
     SIGTERM /    │ sys.shutdown
     SIGINT       ▼
           ┌─────────────┐   final autosave, on_exit policy (hold|fade|black), stop
           │ ShuttingDown│   output, write clean-shutdown marker, join threads (5 s cap)
           └─────────────┘
```

`Running` carries two orthogonal flags exposed in status: `outputs: Armed | Disarmed` and `blackout: bool` (§16.2). Engine status is published on topic `engine.status`:

```rust
pub enum EngineMode { Booting, Loading { project: String, progress: f32 }, Idle, Running, ShuttingDown }

pub struct EngineStatus {
    pub mode: EngineMode,
    pub safe_mode: Option<SafeModeReason>,
    pub outputs_armed: bool,
    pub blackout: bool,
    pub freeze: bool,
    pub doc_rev: DocRev,
    pub show_epoch: Epoch,
    pub render_backend: RenderBackendKind, // Gpu{adapter}, Cpu
    pub render_hz: f32,
    pub uptime_s: u64,
    pub recovered_from_crash: bool,
}
```

### 2.3 Runtime discovery file

On successful bind, the engine writes `<runtime_dir>/luxgraph/engine-<port>.json` (Linux: `$XDG_RUNTIME_DIR`, macOS: `~/Library/Application Support/LuxGraph/run`, Windows: `%LOCALAPPDATA%\LuxGraph\run`), mode `0600` (Windows: ACL limited to the current user):

```json
{ "schema": "luxgraph/runtime@1.0.0", "pid": 12345, "port": 7700, "bind": "127.0.0.1",
  "token": "<base64url 32 random bytes>", "started": "2026-12-07T10:00:00Z", "project": "/path/show.lux" }
```

Studio reads it to reattach. The file is deleted on clean shutdown. A stale file (pid not alive) is ignored and overwritten. The token in this file is the **local owner token** (role `admin`, §15).

### 2.4 Single-instance rules

* One engine per **port**: bind failure → exit code 3 with a clear error (unless `--port 0`, which picks a free port and writes it in the runtime file).
* One engine per **project directory**: `show.lux/.lock` holds `{pid, host, started}`. Opening a locked project that is live on another pid → `ProjectLocked` error; `--force-unlock` overrides. Stale locks (pid dead, same host) are taken over with a warning.

---

## 3. Threads, priorities and scheduling per OS

### 3.1 Thread inventory

This refines spine §5.1. Threads added by accepted spine changes (SC-1 Supervisor, SC-2 Compiler/Graveyard/Preview, SC-04-3 Serial writers, SC-05-10 Link, SC-06-3 Audio-out) are folded into the spine (§26). This table is the single thread inventory for all specs (ERRATA E22).

| Thread | Count | Class | Created by | Owns | Blocks? | Allocates? |
|---|---|---|---|---|---|---|
| **Supervisor** (SC-1) | 1 | RtHighest (sleeps mostly) | main | heartbeat table, crash-loop counter, restart policy | sleeps only | no (after init) |
| **Control** | 1 | Normal | main | `Document`, `UndoLog`, `ClientRegistry` view, compile requests, publication and retirement, autosave scheduling | yes | yes |
| **Compiler** (SC-2, dedicated serial worker) | 1 | Low | main | compile memo cache, previous `StatePlan` mirror, per-graph generation coalescing (02 §6.16); fans out per-graph codegen and shader compiles to Workers and gathers results; the only assembler of `CompiledShow` | yes | yes |
| **Render** | 1 | Rt | main | `RtState` (ControlState), `StateStore` (node state, indexed array), clock tick, transport advance (06), scan/test-pattern override generation (§8.1) | **no** | **no** (steady state) |
| **Render pool** | `n_cpu_render` (default: physical cores − 2, min 1) | RtPool | Render backend init | CPU backend fork-join workers (02), colour pass chunks (04), swap-time pixel-state gather (§7.6) | no | no |
| **Output** | 1 (M0–M5); option for 1 per NIC group in M6 | RtHighest | main | sockets, packet buffers, per-device schedules, `OutputRtPackage` (04); sends **all** packets on output sockets incl. discovery/poll and periodic `TcGen` jobs (Art-Net timecode, FPP multisync; ERRATA E12) | **no** (non-blocking I/O) | **no** |
| **Serial writer** (SC-04-3) | 1 per serial output device (M3) | NormalHigh | Control (on plan install) | the TTY/FTDI handle; blocking writes from a latest-wins SPSC slot ring fed by Output (C32) | yes (own thread only) | no (steady state) |
| **Audio capture** | per input device | OS-managed (cpal callback) | cpal | none; copies samples into SPSC ring | no | no |
| **Audio analysis** (SC-05-10) | 1 | Rt | main | FFT plans, onset/beat state (05), LTC decoding (06, publishes `tc_ltc`) | no | no |
| **Audio-out callback** (SC-06-3) | per output device (M4) | OS-managed (cpal output callback) | cpal | reference-audio playback, LTC generation (06); reads `audio_pcm`, `transport_clock` | no | no |
| **Link** (SC-05-10) | 1 (when Link enabled, M2) | NormalHigh | main | `rusty_link` session; publishes `LinkSnapshot` (C18); consumes `link_cmd_rt`/`link_cmd_ctl` (05 §8.5) | yes (non-RT) | yes |
| **IO** | 1 | NormalHigh | main | MIDI ports, OSC socket, HID, DMX/Art-Net/sACN input, MTC/Art-Net/FPP timecode decoders (publishes `tc_io`), MIDI clock in; **receives only** on cloned handles of output sockets (SC-04-5) | yes (poll with timeout) | yes (outside fast path) |
| **API** | tokio multi-thread runtime, 2 workers (+ blocking pool, max 8) | Normal | main | WS/HTTP/MCP connections, preview encoders' scheduling | yes | yes |
| **Preview** (SC-2) | 1 | Low | main | preview conversion/encoding (§10.8) | yes | bounded |
| **Workers** | pool, default `max(2, n_cpu/4)` | Low | main | asset decode, shader compile (naga), per-graph codegen for the Compiler, autosave serialization, analysis; AI jobs only in a **bounded AI sub-pool** governed by the AI governor (SC-08-2, 08) | yes | yes |
| **Media decode** | per playing video clip, capped (default 4) | NormalHigh | Workers on demand | decoders feeding preallocated frame rings (02/03) | yes | yes (not RT) |
| **Graveyard** (SC-2) | 1 | Low | main | drops retired shows/state/output packages off RT threads; keeps the 60 s **state grace pool** (§7.6) | yes | frees |

**Invariant T1:** No code reachable from `Render::tick`, `Output::run_once`, `Audio::analyze` or the audio-out callback takes a `Mutex`, `RwLock`, `Condvar`, makes a syscall that can block (file I/O, blocking socket I/O, `futex` wait), allocates, or frees heap memory. Exceptions: non-blocking `sendto`/`sendmmsg` on output sockets; `clock_gettime`; the sleep primitive used for pacing (§4.3); `wgpu` queue submission and buffer mapping polls (§8.4, documented and measured).

**Invariant T2:** Control is the *only* thread that mutates the Document. Render is the *only* thread that mutates ControlState and node state. Output is the only thread that writes to output network sockets — including discovery/poll packets and generated timecode/multisync packets (04 §10 TimerQueue job kind `TcGen`, reading `transport_clock`; ERRATA E12). IO only receives, on cloned handles of the same sockets. Each serial device handle is written only by its Serial writer thread, fed by Output. MTC (MIDI out, IO thread) and LTC (audio-out callback) generation stay where 06 places them.

### 3.2 Priority classes per OS

Abstract classes map to OS mechanisms in `lux-core::rt::thread`:

```rust
pub enum ThreadClass {
    RtHighest,   // Output, Supervisor
    Rt,          // Render, Audio analysis
    RtPool,      // Render pool
    NormalHigh,  // IO, Link, Serial writers, Media decode
    Normal,      // Control, API
    Low,         // Compiler, Workers (incl. AI sub-pool), Preview, Graveyard
}
// cpal callbacks (audio capture, audio-out) are promoted by the OS/cpal, not by us.

pub struct RtParams {
    pub period: Duration,        // used by macOS time-constraint policy
    pub computation: Duration,   // expected busy time per period
    pub constraint: Duration,    // deadline within period
}

pub fn promote_current_thread(class: ThreadClass, rt: Option<RtParams>) -> PromotionResult;

pub enum PromotionResult {
    Full,                         // got the requested RT policy
    Degraded { got: String, why: String }, // e.g. nice -10 instead of SCHED_FIFO
    None { why: String },
}
```

The result of every promotion is logged and reported in `sys.status.threads[]`. A degraded promotion is a **warning**, never a startup failure.

| Class | Linux | macOS | Windows |
|---|---|---|---|
| RtHighest | `SCHED_FIFO` prio 80 (Supervisor 85) | `THREAD_TIME_CONSTRAINT_POLICY` (period = device grid quantum 1 ms, computation 0.3 ms, constraint 1 ms, preemptible) | MMCSS task `"Pro Audio"` + `AvSetMmThreadPriority(AVRT_PRIORITY_CRITICAL)`; fallback `THREAD_PRIORITY_TIME_CRITICAL` |
| Rt | `SCHED_FIFO` prio 70 | time-constraint policy (period = P, computation = measured p95 render time clamped to [1 ms, 0.75·P], constraint = P) | MMCSS `"Pro Audio"` + `AVRT_PRIORITY_HIGH`; fallback `THREAD_PRIORITY_HIGHEST` |
| RtPool | `SCHED_FIFO` prio 65 | QoS `QOS_CLASS_USER_INTERACTIVE` | MMCSS `"Games"` / `THREAD_PRIORITY_ABOVE_NORMAL` |
| NormalHigh | `SCHED_OTHER` nice −5 | QoS `USER_INTERACTIVE` | `THREAD_PRIORITY_ABOVE_NORMAL` |
| Normal | nice 0 | QoS `USER_INITIATED` | `THREAD_PRIORITY_NORMAL` |
| Low | nice 10 | QoS `UTILITY` | `THREAD_PRIORITY_BELOW_NORMAL` |

Implementation uses the `thread-priority` and `audio_thread_priority` crates where they cover the case. VERIFY: `audio_thread_priority` exposes macOS time-constraint and Linux rtkit promotion for arbitrary threads (it was designed for audio callbacks; may need a thin custom FFI).

#### 3.2.1 Linux details

* **Acquire RT:** try `pthread_setschedparam(SCHED_FIFO)` directly (works with `CAP_SYS_NICE` or `RLIMIT_RTPRIO ≥ prio`). If `EPERM`, try **rtkit** over D-Bus (`org.freedesktop.RealtimeKit1.MakeThreadRealtime(tid, prio)`), which requires `RLIMIT_RTTIME` to be set on the process first. VERIFY: rtkit's default `MaxRealtimePriority` is low (commonly 20) — our priorities are then compressed to `min(requested, rtkit_max)` preserving order. If that fails, fall back to `SCHED_OTHER` with nice −10 (needs `CAP_SYS_NICE`), else nice 0.
* **Runaway protection:** a SCHED_FIFO thread in a tight loop can starve the box. We rely on (a) the kernel RT throttling default (`sched_rt_runtime_us = 950000` of `1000000`, VERIFY on target distros), (b) setting `RLIMIT_RTTIME` (soft 200 ms CPU without blocking → SIGXCPU, which we catch and demote), and (c) all RT loops sleeping every period by design.
* **Memory:** `mlockall(MCL_CURRENT | MCL_FUTURE)` when `rt.lock_memory = true` (default on installs, off on desktop) to avoid page faults on RT threads; requires `RLIMIT_MEMLOCK`. RT thread stacks are pre-faulted (touch 256 KiB at thread start).
* **systemd unit (installs, shipped in packaging):**
  ```ini
  [Service]
  ExecStart=/usr/bin/lux-engine run --project /srv/show.lux --serve 0.0.0.0:7700 --arm
  Restart=always
  RestartSec=2
  LimitRTPRIO=95
  LimitMEMLOCK=infinity
  LimitRTTIME=200000
  Nice=-5
  WatchdogSec=10       # engine pings sd_notify WATCHDOG=1 from Supervisor
  ```
* **SBC (Pi 5):** recommended `cpufreq` governor `performance`; optional `isolcpus` + `rt.affinity` config to pin Output to an isolated core and Render to another.

#### 3.2.2 macOS details

* Time-constraint policy via `thread_policy_set(mach_thread_self(), THREAD_TIME_CONSTRAINT_POLICY, …)`; values converted to Mach absolute time units with `mach_timebase_info`.
* **App Nap / timer coalescing:** the engine calls `NSProcessInfo.beginActivity(options: [.userInitiated, .latencyCritical], reason:)` at boot and holds it for its lifetime. Without this, a headless sidecar is throttled when Studio is hidden. VERIFY: `latencyCritical` is the right flag (`NSActivityLatencyCritical`).
* **Sleep:** while outputs are armed, hold an `IOPMAssertionCreateWithName(kIOPMAssertionTypePreventUserIdleSystemSleep)` (and `PreventUserIdleDisplaySleep` when a display Surface output is active).
* Apple Silicon: RT threads are scheduled on P-cores when using time-constraint policy. VERIFY.

#### 3.2.3 Windows details

* Process priority class `HIGH_PRIORITY_CLASS` (never `REALTIME_PRIORITY_CLASS`).
* RT threads join MMCSS via `AvSetMmThreadCharacteristicsW(L"Pro Audio", &task_index)`.
* **Timers:** pacing uses `CreateWaitableTimerExW(NULL, NULL, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS)` (Windows 10 1803+), VERIFY flag availability on all supported builds; fallback `timeBeginPeriod(1)` for the process lifetime.
* **Power throttling / EcoQoS:** disable via `SetProcessInformation(ProcessPowerThrottling, {ControlMask=EXECUTION_SPEED, StateMask=0})` and the equivalent `SetThreadInformation(ThreadPowerThrottling)` on RT threads. VERIFY struct names.
* **Sleep:** `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED [| ES_DISPLAY_REQUIRED])` while armed.

### 3.3 Affinity

`rt.affinity` (optional) maps thread names to CPU sets; empty = OS default. On hybrid CPUs (Intel P/E cores) we do not pin by default; we rely on priority. Pinning is recommended only on SBC/installs.

### 3.4 Thread start order and shutdown order

Start: Supervisor → Graveyard → Control → Compiler → Output (disarmed, sends nothing) → Render (with an empty CompiledShow; produces black) → Audio (capture, analysis, audio-out) → Link → IO → API → Preview → Workers. Serial writer threads are spawned by Control when a plan containing serial devices is installed. Then load project.

In M0 only Supervisor → Control → Output → Render (+ render pool) exist (§24).

Shutdown: API stops accepting → IO → Link → Audio → apply `on_exit` policy (Render fades to black over `fade_ms` or Output holds/blacks) → Output sends final frames (+ sACN stream-terminated, 04) → Serial writers → Render → Compiler → Control (final autosave, clean marker) → Supervisor. Each join has a timeout (default 2 s, total 5 s); timed-out threads are abandoned and the process exits with code 0 if the clean marker was written, else 70.

---

## 4. Clock and timing

### 4.1 Time types (`lux-core::time`)

```rust
/// Engine monotonic time: nanoseconds since engine clock epoch (process start).
/// Source: Instant (CLOCK_MONOTONIC on Linux, mach_continuous_time on macOS, QPC on Windows).
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Serialize, Deserialize)]
pub struct MonoNs(pub u64);

/// Signed duration in ns (for offsets and drift).
pub struct DeltaNs(pub i64);

/// Render frame number since epoch grid origin (not since start: see §4.3).
pub struct FrameIndex(pub u64);

/// Musical time (quarter-note beats) as f64; 06 (transport owner) defines bars and tempo maps.
pub struct Beats(pub f64);

/// Timecode position (SMPTE), defined in 06; referenced here as a clock source.
pub struct TimecodePos { pub h: u8, pub m: u8, pub s: u8, pub f: u8, pub rate: TcRate }

pub trait Clock: Send + Sync {
    fn now(&self) -> MonoNs;
}

pub struct SystemClock { origin: Instant }       // production
pub struct VirtualClock { now: AtomicU64 }       // tests, offline render; advanced explicitly
```

**Clock source choice per OS.** On macOS we use `mach_continuous_time` (advances during sleep) rather than `mach_absolute_time` (stops during sleep), so that sleep/resume is detected as a large jump rather than silently freezing time. On Linux `CLOCK_MONOTONIC` does not advance during suspend; we additionally read `CLOCK_BOOTTIME` once per second in the Supervisor to detect suspend (difference jump > 1 s ⇒ `ClockEvent::Resumed`). VERIFY: Rust `Instant` on macOS uses `mach_absolute_time` (or `clock_gettime(CLOCK_UPTIME_RAW)`) — so we implement `SystemClock` on macOS with a direct `mach_continuous_time` call.

### 4.2 Clock domains

| Domain | Source | Mapping to `MonoNs` | Owner |
|---|---|---|---|
| Engine | `SystemClock` | identity | this spec |
| Audio device (capture) | sample counter in cpal callback + callback timestamp | linear fit (`ClockMap`) updated per callback | 05 |
| Audio device (output / reference audio) | audio-out callback sample counter (`audio_clock`, C24) | `ClockMap` | 06 |
| Ableton Link | `rusty_link` host time (µs, `std::chrono::steady_clock` domain of the Link library) | offset fit; Link host clock is monotonic. VERIFY that Link's clock == our monotonic source per OS; if not, fit an offset with a `ClockMap` | 05 (input semantics; feeds 06's transport) |
| MIDI clock | 0xF8 pulses timestamped on IO | PLL (05 §8.6) | 05 (input semantics; feeds 06's transport) |
| Timecode (MTC/Art-Net/FPP on IO → `tc_io`; LTC on Audio analysis → `tc_ltc`) | decoded frames with arrival `MonoNs` | `ClockMap` with PLL; the Render-side chase picks the active source | 06 |
| Wall clock (UTC) | `SystemTime` | only for logs, scheduling (e.g. "start show at 19:00"), never for animation | this spec |
| Cluster (M6) | PTP/NTP | `ClockMap` | M6 |

```rust
/// Maps an external clock (x) to engine time (y = mono) with slewing, never stepping backward.
pub struct ClockMap {
    pub rate: f64,            // d(mono)/d(external), ~1.0
    pub offset_ns: f64,
    pub last_update: MonoNs,
    pub locked: bool,
    pub max_slew_ppm: f64,    // e.g. 500 ppm; larger errors trigger a re-lock (step) only when transport is stopped or on explicit "chase hard"
}
```

**Rule C1:** animation time is never derived from the wall clock. **Rule C2:** external-clock corrections are slewed (bounded rate change) while playing; stepping is allowed only when stopped, on explicit relocate, or when the error exceeds `relock_threshold` (default 2 frames) — then it steps and emits `RtEvent::TransportRelocated`.

### 4.3 Frame pacing (Render)

Render runs on an **absolute grid**: tick `k` is scheduled at `t_k = T0 + k·P`, where `T0` is aligned to a whole multiple of P in engine time (so that a restarted Render thread lands on the same grid). The frame produced at tick `k` is stamped with presentation time `t_k + L` where `L` is the configured pipeline latency (default `1·P`), so animation timestamps are perfectly regular regardless of wake-up jitter.

```text
fn render_loop():
    k = ceil((clock.now() - T0) / P)
    loop:
        deadline = T0 + k*P
        sleep_until(deadline)                    // hybrid sleep (§4.4)
        woke = clock.now()
        lateness = woke - deadline
        if lateness > P * max_late_periods:      // default 2: we fell badly behind
            skipped = floor(lateness / P)
            k += skipped                          // resync: do NOT burst catch-up frames
            stats.frames_skipped += skipped
            deadline = T0 + k*P
        frame_time = deadline + L
        tick(k, frame_time)                      // §8.1
        stats.record(render_ns = clock.now() - woke, lateness)
        heartbeat.render.store(k)
        k += 1
```

* No drift accumulates: the deadline is computed from `k`, never by adding P to the previous wake time.
* Changing `render_hz` at runtime: the new period takes effect on the next tick with `T0' = deadline_k`, `k' = 0` (grid restarts at a frame boundary); emits `RtEvent::RateChanged`.
* **Late frame:** if `tick` overruns (render time > P), the next deadline is already in the past; we start immediately (lateness < 2P) — this naturally produces one late frame, not a burst. Output keeps the last complete frame in the meantime (§8.3).

### 4.4 Sleep primitive

```rust
pub fn sleep_until(clock: &dyn Clock, deadline: MonoNs, spin_window: Duration /* default 300 µs */);
```

1. If `deadline − now > spin_window`: OS sleep until `deadline − spin_window` (Linux: `clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME)`; macOS: `mach_wait_until`; Windows: high-resolution waitable timer).
2. Spin with `std::hint::spin_loop()` until `deadline`; yield every 50 µs of spinning (`sched_yield` / `SwitchToThread`).

`spin_window` is configurable; set to 0 on SBC battery/thermal-constrained installs (`rt.spin_us = 0`), giving ~50–100 µs typical wake jitter on Linux PREEMPT_DYNAMIC (VERIFY on Pi 5) — still within the 1 ms p99 target.

### 4.5 Output timing contract (implemented by 04)

The Output thread schedules each device on its own grid (`FreeRun { hz }`) or locked to render ticks (`FrameLocked { offset }`):

* `FrameLocked`: device sends at `t_k + offset`. `offset` defaults to `adaptive`: `p99(render_time) + 1 ms`, recomputed every 2 s and slewed by at most 0.5 ms per update, clamped to `[1 ms, P]`. Rationale: low input-to-photon latency (spine §15: < 1 frame + 2 ms holds when p99 render ≤ ~1 ms) while keeping packet times regular.
* If the frame for tick `k` is not published by `t_k + offset`, the device sends the latest published frame (`late_frames += 1`). Never waits.
* `FreeRun`: sends latest frame at its own rate (e.g. 40 Hz WLED, 44 Hz DMX).

**Input-to-photon target (SC-11, folded into spine §15).** The spine target (< 1 frame + 2 ms) holds when p99 render time ≤ ~1 ms with the adaptive FrameLocked offset; for heavy shows the latency is `≤ P + p99_render + 1 ms`. The **GPU colour path adds the readback latency** (§8.4, `gpu.readback_latency_frames`, typically 1–2 frames); the CPU colour path (below 04's ~200k-pixel threshold) does not (ERRATA E7).

### 4.6 Sleep/resume and clock jumps

On `ClockEvent::Resumed` (or lateness > 1 s): Render resyncs `k`; transport behaviour (06 §7) per setting `transport.on_resume = continue | pause` (default `continue` for installs: the show resumes at the position it would have been at; `pause` for desktop editing). Output marks all devices `Stale` and re-runs discovery/ARP warm-up (04). Link re-syncs automatically.

---

## 5. State model: Document, ControlState, live ops

### 5.1 Document (`lux-model`)

The Document is a tree of entity maps keyed by typed ULIDs, built on **persistent (structurally shared) collections** (`imbl`), so that:

* cloning a Document is O(1) — used for compile snapshots, autosave, dry-run validation, transactions, AI branches;
* a failed batch is rolled back by restoring the pre-batch clone;
* compile workers read a snapshot without locks while Control keeps editing.

```rust
// lux-core::id
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Id<T> { raw: Ulid, _t: PhantomData<fn() -> T> }
pub type PropId = Id<Prop>; pub type GraphId = Id<Graph>; pub type NodeId = Id<Node>;
pub type TrackId = Id<Track>; pub type ClipId = Id<Clip>; pub type BusId = Id<Bus>;
pub type SceneId = Id<Scene>; pub type ControllerId = Id<Controller>; pub type OutputId = Id<Output>;
pub type MacroId = Id<Macro>; pub type ModulatorId = Id<Modulator>; pub type MappingId = Id<Mapping>;
pub type ModRouteId = Id<ModRoute>; pub type CueListId = Id<CueList>; pub type InsertId = Id<Insert>;
pub type AssetId = Id<Asset>; // content hash-addressed assets keep a ULID handle + sha256

pub type IdMap<K, V> = imbl::OrdMap<K, V>;   // ordered for deterministic serialization

// lux-model::document
#[derive(Clone)]
pub struct Document {
    pub rev: DocRev,
    pub meta: ProjectMeta,                       // name, created, app version, schema versions
    pub settings: ProjectSettings,               // render_hz, color defaults, launch quantize, settings.session (05), etc.
    pub stage: Stage,                            // 03: props, fixtures, surfaces, controllers, canvases; controllers embed
                                                 // 04's data-only output doc types (ControllerOutput, PortOutput, ProtocolSettings…)
                                                 // from lux-stage::output_doc (ERRATA E3)
    pub graphs: IdMap<GraphId, Arc<Graph>>,      // 02: reusable graphs/presets
    pub tracks: IdMap<TrackId, Track>,           // 05
    pub track_order: imbl::Vector<TrackId>,
    pub buses: IdMap<BusId, Bus>,
    pub master: Master,
    pub clips: IdMap<ClipId, Clip>,              // clips own or reference a GraphId
    pub scenes: imbl::Vector<Scene>,
    pub arrangement: Arrangement,                // 06
    pub modulators: IdMap<ModulatorId, Modulator>,
    pub mod_routes: IdMap<ModRouteId, ModRoute>, // 05 (SC-05-5)
    pub cue_lists: IdMap<CueListId, CueList>,    // 05 (SC-05-5)
    pub macros: IdMap<MacroId, Macro>,
    pub mappings: IdMap<MappingId, Mapping>,     // MIDI/OSC/HID → ParamPath
    pub assets: IdMap<AssetId, AssetRef>,
    pub extensions: IdMap<String, serde_json::Value>, // namespaced, opaque, round-tripped
}
```

`Arc<Graph>` inside a persistent map: graphs are edited by replacing the `Arc` with a modified clone (`Arc::make_mut`); graph-internal collections are themselves `imbl` so a node edit in a 500-node graph copies O(log n).

**Invariants D1–D6:**

| ID | Invariant | Checked |
|---|---|---|
| D1 | Every `Id` referenced exists (no dangling references), except in `extensions` | after each batch (debug: full check; release: incremental check of touched entities) |
| D2 | IDs are globally unique across all entity kinds | at create |
| D3 | `rev` increases by exactly 1 per applied batch | by construction |
| D4 | Every parameter value in the Document conforms to its `ParamMeta` (type, range after clamping policy) | at `SetProperty` / create |
| D5 | The Document is serializable and round-trips (`serialize ∘ deserialize = id`) | property test |
| D6 | Semantic validity (graph type correctness, cycles, port compatibility) is **not** a Document invariant; it is a compile diagnostic. A Document may contain a broken graph; it renders that node black (spine principle 3). | — |

### 5.2 Paths

Two path kinds share one grammar (spine §7):

```rust
/// Address of any Document property (superset of ParamPath): used by SetProperty, patches, queries.
pub struct DocPath(SmallVec<[Seg; 8]>);
pub enum Seg { Key(&'static str /* interned */), Id(Ulid), Index(u32), Name(CompactString) }

/// Address of a modulatable / mappable parameter. Always resolves to a ParamMeta.
pub struct ParamPath(DocPath);

impl FromStr for DocPath { /* "/tracks/01J.../mixer/opacity" */ }
```

Rules: segments are `/`-separated; IDs are 26-char Crockford ULIDs; `Index` only for ordered collections (`/scenes/3`) and for physically stable numbers; keys are `[a-z0-9_]+`. Path families owned by other specs and fixed by accepted spine changes: inserts use stable ids (`/tracks/{trackId}/inserts/{insertId}/…`, `/buses/{busId}/inserts/{insertId}/…`, `/master/inserts/{insertId}/…`; SC-05-1); mixer paths use `opacity`/`intensity` and the grand master is `/master/intensity` (no `volume`, no `/master/brightness`; SC-05-2, ERRATA E8); output ports are addressed by physical port number, `/outputs/{controllerId}/ports/{portIndex}/{param}` (SC-03-5 as amended, ERRATA E4). A `ParamRegistry` (built from the Document + node registry) answers `meta(&ParamPath) -> Option<&ParamMeta>` and enumerates all params (for OSC/MCP generation).

```rust
pub struct ParamMeta {
    pub ty: ParamType,            // F32, I32, Bool, Enum{variants}, Color, Vec2/3/4, Trigger, String
    pub range: Option<(f64, f64)>,
    pub unit: Unit,               // None, Percent, Hz, Beats, Seconds, Degrees, Db, Kelvin…
    pub default: Value,
    pub curve: Curve,             // Linear, Exp{k}, Log, Steps(n): UI and normalized mapping
    pub modulatable: bool,
    pub live: bool,               // true → has a ControlState slot; false → doc-only (e.g. a file path)
    pub smoothing_ms: Option<f32>,// default dezipper for live changes
    pub label: CompactString,
    pub group: Option<CompactString>,
}

pub enum Value { F32(f32), I32(i32), Bool(bool), Enum(u16), Color([f32; 4]), Vec2([f32;2]), Vec3([f32;3]), Vec4([f32;4]), Str(CompactString), Trigger }
```

### 5.3 ControlState and slots

ControlState lives in the Render thread (`RtState`). Spine §5.2 says it is "written by Control/IO and read by Render"; we implement this as **message passing to a single writer** (SC-3, folded into spine): Control and IO push `ControlEvent`s into SPSC rings; Render drains them at steps 1a (transport events) and 2 (all others) of the tick (§8.1) and is the only mutator. Readers (UI, OSC feedback, MCP) get a **readback snapshot** published by Render.

**`RtState.slots` is the single live-parameter store for the whole engine (ERRATA E6).** Every live parameter — mixer, stage, output, and every graph node param — has one `SlotId` allocated by the Compiler from the `ParamTable`. 02's `ParamLayout` holds, per param slot, that `SlotId` (there is no `LiveParamTable` or `LiveBindingId`). 06's arrangement layer and 02's live recall/morph write `SlotState` fields only; 05 writes modulation offsets through 02's `ModSink`/`ModBlock` (offset buffer owned by 02).

```rust
// lux-core::rt (RT-safe types: Copy, no heap)
#[derive(Copy, Clone)] pub struct SlotId(pub u32);

/// Who produced a live value or action. Defined here once (ERRATA E11); 05, 06, 07 and 08
/// reference it and never re-declare it. Used for override detection, record modes
/// (touch vs MIDI, 06), auto-pilot hand-off (05), history labelling and telemetry.
#[derive(Copy, Clone, Eq, PartialEq, Debug, Serialize, Deserialize)]
#[repr(u8)]
pub enum SourceTag {
    Ui, Midi, Osc, Hid, Key, Api, Agent, CoPilot, AutoPilot, Cue, Automation, Script,
}

pub struct SlotState {                      // stored in a Box<[SlotState]> sized by ParamTable
    pub doc_value: [f32; 4],                // base value from Document (written by SetDocValue)
    pub live_value: [f32; 4],               // performer value if live_active
    pub live_active: bool,
    pub live_source: SourceTag,             // source of the current live value
    pub arr_value: [f32; 4],                // arrangement automation value (06, SC-06-2)
    pub arr_active: bool,                   // an arrangement lane drives this slot now
    pub arr_overridden: bool,               // live override while arr_active (Back-to-Arrangement indicator)
    pub env_value: [f32; 4],                // Absolute clip-envelope value (06)
    pub env_abs_active: bool,
    pub smoothed: [f32; 4],                 // after dezipper
    pub resolved: [f32; 4],                 // smoothed + modulation offset, clamped (written at step 3; readback/mixer use)
    pub last_change_frame: u64,
}
// Size budget: SlotState must stay ≤ 128 B (watch per SC-06-2); 06 may move arr_*/env_* into a parallel
// array in ArrangementRt indexed by SlotId if the budget is exceeded — semantics unchanged.

pub struct RtState {
    pub epoch: Epoch,
    pub slots: Box<[SlotState]>,            // preallocated by Compiler, moved in at swap
    pub transport: TransportState,          // 06 §7.2 — single owner (lux-show::transport); absorbs 05's beat anchor,
                                            // time_sig, nudge, TapState, LinkRt, MidiClockRt, source_state (ERRATA E1)
    pub session: SessionState,              // playing/queued clips, fixed capacity (05)
    pub modulators: Box<[ModState]>,        // 05
    pub triggers_pending: FixedRing<TriggerEvent, 1024>,
}
```

Values are stored as `[f32;4]` regardless of type (bool → 0/1, enum → index, color → RGBA) so slot storage is uniform and `Copy`. Strings are never live.

**Base-value resolution** (the full modulation stack is 05's; 01 defines only the slot contract):
`base = if live_active { live_value } else if arr_active { arr_value } else if env_abs_active { env_value } else { doc_value }` → `smoothed = dezip(base)` → `resolved = clamp(smoothed + mod_offset)`. The arrangement layer is written at step 1c, before modulation (step 3). Precedence details (lane shadows envelope, `W0612`) are owned by 06 §6.

**Graph ParamBlock composition** (02, normative per ERRATA E6): `base = slots[id].smoothed` → in-graph wiring → `ModBlock` offset → clamp.

### 5.4 LiveOps

```rust
// lux-model::live  (serializable; the API's non-undoable operations)
pub enum LiveOp {
    SetLive   { path: ParamPath, value: Value, smoothing_ms: Option<f32> },
    SetLiveNormalized { path: ParamPath, norm: f32 },   // 0..1 through ParamMeta.curve
    ReleaseLive { path: ParamPath },                    // drop live override → back to doc/automation
    ReleaseAllLive { scope: Option<DocPath> },
    Trigger   { path: ParamPath },
    Transport(TransportOp),                             // full enum defined by 06 §7.3 (ERRATA E1, SC-06-9); 01 does not list ops
    Clip(ClipOp),                                       // 05: Launch{clip, quantize: Option<Quantize>, velocity}, Stop{track}, Release (gate)
    Scene(SceneOp),                                     // 05: Launch{scene}, StopAll
    Crossfader { value: f32 },
    Perf(PerfOp),                                       // 05 (SC-05-7): Flash{target, on}, Solo/Mute/Cue toggles, AutoPilot(op), BackToArrangement
    Cue(CueOp),                                         // 05 (SC-05-7): Go/Back/Goto on a cue list
    Output(OutputOp),                                   // Arm, Disarm, Blackout(bool), Freeze(bool), MasterDim(f32), Identify{..},
                                                        // TestPattern(TestPatternRequest), Scan(ScanModeOp) — §5.4.1
    Panic,                                              // §16.3
    Capture { scope: Option<DocPath>, label: Option<String> }, // live → doc (creates ONE Command batch)
}
```

Every LiveOp is stamped with the caller's `SourceTag` (derived from `Origin.kind`, §6.5, or from the input mapping) before it becomes a `ControlEvent`. For clients of kind `CoPilot` and `Agent`, 08's `AgentLiveGuard` hook runs on Control before LiveOp → ControlEvent conversion (SC-08-4).

#### 5.4.1 Test patterns and scan mode (ERRATA E13, SC-08-5)

* `TestPattern` (enum shared by 04 and 07 R10; defined in `lux-output`, mirrored in `lux-api::proto`) and `ScanMode { program, devices }` are specified by 04. Patterns are **generated on Render as a master-Frame override** (bits map to PixelTable indices, so pixel identity is preserved), passed through a dedicated *scan* `ColorProgram` (calibration and dither off, fixed W policy), and encoded normally. Output only records `pattern_sent { id, mono_ns }` per device in `OutputStats`.
* Scan mode is exclusive over its devices, refused while show lock is on (§14.4), and cleared by blackout and panic. Scan programs are moved to Render in a `ShowSwap`-like install and retired via the Graveyard (never last-dropped on an RT thread).
* `Identify`/`TestPattern` requests from 07 (R10, `output.test_pattern`) map to the same Render-side override; any `OutputCmd::TestPattern` sent to Output carries only per-device bookkeeping (which devices, `pattern_sent` recording), never pixel logic. `engine.status` lists active test overlays.

LiveOps travel API → Control → (validate path → slot lookup) → `ControlEvent` → Render. The IO thread has a **fast path**: MIDI/OSC mappings are compiled into a `MappingTable` (in CompiledShow) that resolves input → `SlotId` directly on the IO thread, pushing `ControlEvent::SetSlot` (with `SourceTag::Midi`/`Osc`/`Hid`/`Key`) straight to Render without involving Control (spine §5.1 "IO → Render for low latency"). IO also pushes a copy to Control at a decimated rate only if the value must be persisted or echoed (e.g. OSC feedback is served from the readback snapshot, so normally not needed).

`Output(OutputOp)`'s `Blackout`/`Freeze`/`MasterDim` additionally write the `OutputOverrides` atomics directly (§16.2) so they work even if Render is stalled.

### 5.5 Edit mode, show mode, capture

| Mode | UI fader drag | Undo entry | Notes |
|---|---|---|---|
| **Edit** (default in Studio) | `gesture.begin` → stream of `live.set` (instant feedback) → `gesture.end{commit:true}` → one `SetProperty` command (old = value at begin) | one per gesture | live override released after commit (doc value now equals it) |
| **Show** | `live.set` only | none | live overrides persist; shown with a "live" badge |
| **Capture** (show mode) | `LiveOp::Capture{scope}` | one batch for all captured params | Control reads current live values from readback snapshot, emits `SetProperty` for each, then `ReleaseLive` for each |

The mode is per **client** (`session.mode`), not global; a global **show lock** (§14.4) additionally restricts document edits.

### 5.6 Readback snapshot

Render publishes, every `readback_every` ticks (default every 2nd tick at 60 Hz = 30 Hz), a `Readback` into a `triple_buffer`:

```rust
pub struct Readback {
    pub epoch: Epoch,
    pub frame: FrameIndex,
    pub frame_time: MonoNs,
    pub resolved: Box<[[f32; 4]]>,   // per slot, preallocated to max slots; len = slots in epoch
    pub live_mask: Box<[u64]>,       // bitset: live_active per slot
    pub arr_mask: Box<[u64]>,        // bitset: arr_overridden per slot (06, SC-06-2)
    pub bta_needed: bool,            // any track or slot overridden vs arrangement (Back to Arrangement lit)
    pub transport: TransportSnapshot,// 06 §7.2 (single owner)
    pub session: SessionSnapshot,    // fixed capacity: playing/queued clip per track
    pub meters: MeterBlock,          // per-track/bus luminance & peak (05), PSU power estimate (04)
}
```

Buffers are allocated by the Compiler at max size for the epoch and handed over with the show swap (§7.6); Render writes in place. Control (for capture and status) and the API (for `ctl.values` streams and OSC feedback via IO) read the latest snapshot.

---

## 6. Commands, validation, undo/redo

### 6.1 Command enum

Commands are **intent-level, typed**, and **self-contained** (carry all IDs they need; client may pre-generate IDs). One top-level enum namespaces per subsystem; each subsystem spec owns its variants. The framework below is owned by 01.

```rust
// lux-model::command
#[derive(Clone, Serialize, Deserialize, JsonSchema, specta::Type)]
#[serde(tag = "kind", content = "args")]
pub enum Command {
    /// Generic property write. Covers ~70% of edits (param defaults, names, colours, flags).
    Set(SetProperty),
    /// Insert/remove/move in an ordered collection addressed by DocPath.
    ListOp(ListOp),
    Project(ProjectCommand),        // 06: settings, metadata
    Stage(StageCommand),            // 03: AddProp, RemoveProp, SetPixelPositions, AddController, PatchPort, …
    Graph(GraphCommand),            // 02: AddNode, RemoveNode, Connect, Disconnect, Group/Ungroup, ReplaceGraph…
    Mixer(MixerCommand),            // 05: AddTrack, RemoveTrack, AddSend, AddInsert, …
    Session(SessionCommand),        // 05: CreateClip, MoveClip, SetFollowAction, AddScene…
    Arrangement(ArrangementCommand),// 06: PlaceClip, AddAutomationPoint(s), TempoMap edits…
    Modulation(ModulationCommand),  // 05: AddModulator, Attach{param, depth, polarity, curve}, mod_routes
    Mapping(MappingCommand),        // 05: Bind{source, target ParamPath, transform}, Unbind
    Cue(CueCommand),                // 05 (SC-05-5): cue lists and cues
    Asset(AssetCommand),            // 06: Register{hash, meta}, Remove, Relink
    Extension { ns: String, cmd: serde_json::Value }, // opaque, round-tripped, no engine effect
}

pub struct SetProperty { pub path: DocPath, pub value: Value, pub expect: Option<Value> }

pub enum ListOp {
    Insert { list: DocPath, index: u32, item: serde_json::Value /* typed by list schema */ },
    Remove { list: DocPath, index: u32, expect_id: Option<Ulid> },
    Move   { list: DocPath, from: u32, to: u32 },
}
```

Design rules:

1. **No "Batch" variant** — atomicity belongs to the envelope (§6.3), keeping commands flat and inverses simple.
2. **Delete commands capture nothing from the client**; the handler captures the removed entity (and all edges referencing it) into the inverse, so undo restores identical IDs.
3. **Client-supplied IDs** are allowed on create (so a batch can create a node and connect it). Collision → `ValidationFailed::DuplicateId`. Absent IDs are server-generated and returned in the result's `created` list.
4. Commands are **idempotency-keyed** by envelope `(client_id, seq)` (§6.3): a retransmitted batch after reconnect is not applied twice.
5. Every command has a **canonical JSON** form used in the journal, MCP, and tests.

### 6.2 Handler framework

```rust
pub trait CommandHandler {
    type Cmd;
    /// Validate and apply to `doc`. Must be atomic per command: on Err, `doc` is untouched
    /// (handlers may rely on the batch-level imbl snapshot restore for multi-step internals).
    fn apply(&self, doc: &mut Document, cmd: &Self::Cmd, cx: &mut ApplyCx) -> Result<Applied, CmdError>;
}

pub struct ApplyCx<'a> {
    pub registry: &'a NodeRegistry,      // 02, for param metadata of node types
    pub id_gen: &'a mut IdGen,
    pub origin: &'a Origin,
    pub limits: &'a DocLimits,
}

pub struct Applied {
    pub inverse: SmallVec<[Command; 1]>, // applying these restores the pre-state exactly
    pub dirty: DirtySet,                 // §7.2
    pub changes: SmallVec<[Change; 4]>,  // for patch generation (§10.5)
    pub created: SmallVec<[Ulid; 2]>,
    pub coalesce_key: Option<CoalesceKey>,
}

pub enum Change {
    Upsert { path: DocPath },            // entity or property replaced/created → patch serializes current value
    Remove { path: DocPath },
    ListInsert { list: DocPath, index: u32 },
    ListRemove { list: DocPath, index: u32 },
    ListMove { list: DocPath, from: u32, to: u32 },
}
```

`SetProperty` is dispatched by a **property schema registry**: each Document struct derives `Reflect`-style accessors (`lux-model-derive`: `#[derive(DocNode)]`) providing `get(path) -> Value`, `set(path, Value) -> Result<Value /*old*/>`, plus metadata (type, range, live). Inverse of `Set` is `Set` with the old value.

### 6.3 Envelope, batches, transactions

```rust
pub struct CommandEnvelope {
    pub client: ClientId,
    pub seq: u64,                        // per-client monotonic; dedupe window 1024
    pub commands: Vec<Command>,          // applied atomically, in order
    pub label: Option<String>,           // undo label; default derived ("Set opacity", "Add 3 nodes")
    pub undo: UndoPolicy,                // Record (default) | Skip (system ops like asset relink on load, and cosmetic
                                         // writes such as `Set /clips/{id}/thumbnail` — 07 R12; still journaled)
    pub group: Option<GroupRef>,         // gesture id or txn id → coalescing (§6.6)
    pub base_rev: Option<DocRev>,        // optional optimistic-concurrency precondition (§14.2)
    pub dry_run: bool,                   // validate + report dirty/diagnostics; never mutates
}

pub struct ApplyResult {
    pub rev: DocRev,
    pub created: Vec<Ulid>,
    pub undo_entry: Option<UndoEntryId>,
    pub diagnostics: Vec<Diagnostic>,   // only for dry_run with compile=true, or warnings (clamped values)
}
```

**Batch algorithm (Control thread):**

```text
fn apply_envelope(env):
    if dedupe.contains(env.client, env.seq): return cached result
    authorize(env.client.role, env.commands)?                 // §15
    if let Some(r) = env.base_rev: check_conflict(r, env)?    // §14.2
    snapshot = doc.clone()                                    // O(1)
    applied = []
    for cmd in env.commands:
        if elapsed > batch_time_budget (default 50 ms) and env.commands.len() > 1000:
            // giant batch: we still finish (atomicity), but warn and record telemetry
        match dispatch(cmd).apply(&mut doc, ...):
            Ok(a) => applied.push(a)
            Err(e) => { doc = snapshot; return Err(BatchFailed{index, e}) }
    check_invariants_incremental(&doc, touched(applied))?   // D1/D2 on touched; on failure: rollback
    if env.dry_run: result = summarize(applied); doc = snapshot; return result
    doc.rev += 1
    undo_log.record(env, applied)                             // §6.5
    dirty.merge(applied.dirty); patches.queue(applied.changes, doc.rev)
    value_only_updates(applied)                               // §7.3 fast path: SlotUpdate events
    request_compile_if_needed()
    journal.append(env, doc.rev)                              // §16.6
    dedupe.insert(env.client, env.seq, result)
```

**Transactions** (multi-request, used by AI agents and long tools):

* `txn.begin {label}` → `TxnId`. Subsequent `cmd.apply` with `group: Txn(id)` are applied immediately (visible to all, compiled, rendered) but recorded into **one** undo entry.
* `txn.commit` closes the entry. `txn.abort` reverts: if no other client committed in between, restore the pre-txn snapshot (O(1)); otherwise apply the accumulated inverses in reverse order (may fail with `Conflict` if another client deleted something the txn created — then the txn is committed as-is and the error lists unreverted commands).
* Idle timeout 120 s → auto-commit; client disconnect → auto-commit (we never silently discard work).

### 6.4 Validation layers

| Layer | When | Failure effect | Examples |
|---|---|---|---|
| L0 Decode | API thread | request error `-32602` | unknown `kind`, wrong JSON types |
| L1 Authorization | Control, before apply | `Forbidden` | operator role sending `Graph::AddNode`; show lock |
| L2 Structural | handler `apply` | batch rollback, `ValidationFailed{index, reason}` | dangling ID, duplicate ID, index out of range, value type mismatch, string too long |
| L3 Value policy | handler | clamp + warning (default) or reject (`strict: true` per client) | opacity = 1.5 → 1.0 |
| L4 Limits | handler | reject | > `DocLimits.max_nodes_per_graph` (default 10 000), > `max_props` (100 000), JSON payload > 16 MiB |
| L5 Semantic | Compiler | **diagnostics**, never rejects (except `dry_run` callers may choose `reject_on_error`) | type mismatch, cycle without feedback node, missing asset, shader compile error |

### 6.5 Undo/redo

```rust
pub struct UndoEntry {
    pub id: UndoEntryId,                    // u64
    pub label: String,
    pub origin: Origin,                     // client id, ClientKind, user name (below)
    pub forward: Vec<Command>,              // as applied (with server-filled IDs), for redo
    pub inverse: Vec<Command>,              // reverse order already
    pub rev_before: DocRev,
    pub rev_after: DocRev,
    pub touched: SmallVec<[Ulid; 8]>,       // entity ids touched (for scoped undo conflict checks)
    pub coalesce: Option<CoalesceState>,
    pub at: SystemTime,
    pub approx_bytes: u32,
}

pub struct UndoLog {
    entries: VecDeque<UndoEntry>,           // past
    redo: Vec<UndoEntry>,                   // future; cleared on any new recorded entry
    max_entries: usize,                     // default 2000
    max_bytes: usize,                       // default 256 MiB; oldest evicted first
}
```

```rust
/// Defined here once (ERRATA E11); 05, 06, 07 and 08 reference it and never re-declare it.
#[derive(Copy, Clone, Eq, PartialEq, Debug, Serialize, Deserialize, JsonSchema, specta::Type)]
#[serde(rename_all = "kebab-case")]
pub enum ClientKind { Studio, StudioWeb, StudioShow, Remote, Agent, CoPilot, Osc, Script }

#[derive(Clone, Serialize, Deserialize, JsonSchema, specta::Type)]
pub struct Origin {
    pub client: ClientId,
    pub kind: ClientKind,
    pub user: Option<CompactString>,     // display name
    pub session: Option<Ulid>,           // agent session (undo scope "mine")
}
```

`ClientKind` → default `SourceTag` (§5.3): Studio/StudioWeb/StudioShow/Remote → `Ui`, Agent → `Agent`, CoPilot → `CoPilot`, Osc → `Osc`, Script → `Script`. 07's client kind strings `studio`, `studio-web`, `studio-show` are the serde names of the first three variants. `CoPilot` is an in-process client (08) with permissions `read`, `live.launch` and guarded `live.set` (SC-08-4).

**Model:** one **global linear history** (Ableton-like), shared by all clients. Every entry records its origin.

| Request | Behaviour |
|---|---|
| `undo { scope: "global" }` (default for Studio) | Pops the newest entry, applies its `inverse` as a new batch with `UndoPolicy::Skip`, moves it to `redo`. |
| `undo { scope: "mine" }` (default for agents, §13) | Finds the newest entry with `origin.client == caller` (or caller's agent session). If any newer entry from another origin touches an overlapping entity set → `Conflict { blocking: [entry ids] }`; else applies its inverse out of order and removes it from history (selective undo; not redoable). |
| `redo` | Global only; reapplies `forward`. Fails cleanly if inverse-application changed things (cannot happen in linear model). |
| `history.list {limit}` | Labels, origins, timestamps; Studio renders a history panel. |
| `history.jump {entry}` | Repeated undo/redo to reach that point (atomic: one batch). |

Undo/redo produce normal patches and compile requests. Undo never touches ControlState: if an undone `SetProperty` changes a param default while the slot has a live override, the live override still wins (shown in UI).

### 6.6 Grouping and coalescing

```rust
pub enum GroupRef { Gesture(GestureId), Txn(TxnId) }

pub struct CoalesceKey {
    pub client: ClientId,
    pub kind: CoalesceKind,     // SetValue, Rename, MoveNode, MovePropTransform, AutomationDraw…
    pub target: u64,            // hash of DocPath(s)
}
```

Rules applied in `undo_log.record`:

1. **Gesture group:** all envelopes with the same `Gesture(id)` merge into the open entry until `gesture.end`. Merge = keep the **first** inverse per target path, keep the **last** forward per target path.
2. **Txn group:** all envelopes merge (inverses concatenated in reverse order; no per-path dedupe, because structural ops are not commutative).
3. **Implicit coalescing** (no group): if `coalesce_key` equals the top entry's key **and** the top entry is younger than `coalesce_window` (default 800 ms since its last merge) **and** no other entry was recorded since → merge (rule-1 semantics). Covers scripts/OSC sending doc-mode sets and typing in a name field.
4. A gesture end, a different key, an undo, or a redo **seals** the top entry.

**Fader drag (edit mode), end to end:**

```text
UI mousedown  → gesture.begin {gesture: g1, paths: [/tracks/T/mixer/opacity]}
               Control: records begin_values (doc values), marks path "gesture-owned by client C"
UI mousemove  → live.set {path, value} ×N (no undo, no doc change; Render dezippers)
UI mouseup    → gesture.end {gesture: g1, commit: true}
               Control: reads final value = the client's last live.set value (sent in gesture.end as
               `final: {path: value}` to avoid readback races), emits Set{path, final} with
               inverse Set{path, begin_value}, then ReleaseLive{path}. One undo entry "Opacity".
gesture.end {commit:false} (Esc) → ReleaseLive{path}: value snaps back to doc value. No entry.
Client disconnect during gesture → treated as commit:false after 2 s grace (no unintended doc change);
               in show mode the live value stays (it was never a doc change).
```

---

## 7. Compilation: Document → CompiledShow

### 7.1 Overview

```
Control thread                      Compiler thread                       Render / Output
──────────────                      ───────────────                       ───────────────
apply batch → DirtySet ──┐
                         │  CompileJob{doc snapshot, dirty, prev: Arc<CompiledShow>, prev_plan}
                         └──────────────────────────►  incremental compile
                                                        (per-graph generation coalescing; per-graph
                                                         codegen, shader compile, stage tables, LUTs
                                                         fan out to Workers and are gathered here)
                         ◄──────────────────────────  CompileOutcome{show, swap pkg, diagnostics}
publish:
  ArcSwap::store(show)  ────────────────────────────────────────────────►  (readers: Output, API)
  swap_ring.push(ShowSwap) ──────────────────────────────────────────────►  Render applies at tick start
  retire list += prev                                                        epoch ack (atomic)
  on ack: drop prev on Graveyard  ◄──────────────────────────────────────── retired ring
```

The Control thread never compiles itself (SC-2, folded into spine §5.3; except in M0, where Control runs one synchronous full compile at load); it owns scheduling, publication and retirement. **Only the Compiler assembles a `CompiledShow`** (ERRATA E5): 02's per-graph generations are coalesced *inside* the Compiler job, which fans out per-graph codegen and shader compiles to Workers and gathers the results; nothing else installs graph programs. Output-side packages (`OutputRtPackage`, 04 §10.7) are prebuilt by the Compiler as part of the same outcome; Control sends `OutputCmd::InstallPlan` before pushing the matching `ShowSwap`.

### 7.2 Dirty tracking

```rust
bitflags! { pub struct DirtyClass: u32 {
    const VALUE_ONLY   = 1 << 0;  // param default changed; no structural effect → SlotUpdate fast path
    const PARAM_TABLE  = 1 << 1;  // params added/removed (node add/remove, macro add)
    const STAGE        = 1 << 2;  // pixel positions/topology/props → PixelTable
    const CANVAS       = 1 << 3;  // canvases/projections
    const GRAPH        = 1 << 4;  // see graph ids
    const MIXER        = 1 << 5;  // track/bus/send topology, blend modes, inserts
    const MODULATION   = 1 << 6;
    const MAPPING      = 1 << 7;  // MIDI/OSC/HID mapping table
    const OUTPUT_PLAN  = 1 << 8;  // controllers/ports/universes/colour pipeline params (see ids)
    const SURFACES     = 1 << 9;
    const ARRANGEMENT  = 1 << 10; // timeline/automation (06)
    const SETTINGS     = 1 << 11; // render rate, backend, global colour
    const ASSETS       = 1 << 12;
}}

pub struct DirtySet {
    pub classes: DirtyClass,
    pub graphs: SmallSet<GraphId>,
    pub controllers: SmallSet<ControllerId>,
    pub props: SmallSet<PropId>,
    pub stage: StageDirtyDetail,          // 03 (SC-03-7): geometry-only vs topology vs patch vs canvas/buffer changes
    pub arrangement: ArrDirtyDetail,      // 06 (SC-06-4): tempo, lanes, groups, auto_lanes, markers
    pub value_updates: SmallVec<[(ParamPath, Value); 4]>,
}
```

Handlers declare dirt; the compiler expands **dependency propagation** with a static table:

| Changed | Recompile |
|---|---|
| STAGE (props) | `StageCompiler::compile` → `CompiledStage` (PixelTable, canvases, buffers, patch, channels, surfaces; 03 §17) → masks/selections in graph programs referencing those props (02 reports dependency sets) → OutputPlan for controllers whose `PatchTable` entries changed → Readback/meters sizes. A geometry-only change (`StageDirtyDetail`, `GeometryVersion` bump, `TopologyVersion` unchanged) takes the uniform-only fast path: no state remap, no output plan rebuild |
| CANVAS | graph programs using that canvas |
| GRAPH(g) | program for every clip/insert instance using g; ParamTable if param set changed |
| MIXER | MixerProgram; ParamTable |
| OUTPUT_PLAN(c) | that controller's plan only (+ prebuilt `OutputRtPackage`) |
| ARRANGEMENT | `ArrangementProgram`, per lane per `ArrDirtyDetail` |
| SETTINGS(render_hz) | no recompile; `ControlEvent::SetRate` |
| VALUE_ONLY | nothing (fast path) |

### 7.3 Value-only fast path

Most edits (param defaults) never compile. After apply, for each `value_updates` entry whose path exists in the **current** `ParamTable`, Control pushes `ControlEvent::SetDocValue { slot, value }`, which Render writes into `SlotState.doc_value`. Visible on the next tick (meets "within 2 frames"). The Compiler is informed lazily (its snapshot of doc values is refreshed at the next real compile).

This is the **only** doc-value fast path in the engine (ERRATA E5): 02's former `ParamDefaultsUpdate` (an `ArcSwap` defaults array read by Render) is deleted, because a last-reference drop on Render would violate S3. Graph ParamBlock composition reads slots (§5.3).

### 7.4 CompiledShow

```rust
pub struct CompiledShow {
    pub epoch: Epoch,
    pub source_rev: DocRev,
    pub render_hz: f32,
    pub backend: RenderBackendKind,
    pub stage: Arc<CompiledStage>,             // 03 (SC-03-1, ERRATA E4): pixel_table (StageRt), canvases, buffers,
                                               // patch (PatchTable), channels (ChannelTable), surfaces, selections
    pub graphs: Arc<[Arc<GraphProgram>]>,      // 02; indexed by ProgramIdx; shared across epochs when unchanged
    pub instances: Arc<[ProgramInstance]>,     // graph instances (GraphInstanceId of a GraphOwner) → ProgramIdx + state base
    pub mixer: Arc<MixerProgram>,              // 05
    pub modulation: Arc<ModulationProgram>,    // 05
    pub cues: Arc<CueProgram>,                 // 05 (M2)
    pub arrangement: Arc<ArrangementProgram>,  // 06 (M4)
    pub params: Arc<ParamTable>,               // path ↔ slot, metadata snapshot; source of every SlotId (incl. 02 ParamLayout)
    pub mappings: Arc<MappingTable>,           // 05 (IO thread reads this)
    pub output_plan: Arc<OutputPlan>,          // 04: compiled from stage.patch (&PatchTable) and stage.channels (&ChannelTable)
    pub diagnostics: Arc<[Diagnostic]>,
    pub stats: CompileStats,                   // durations per stage, reused parts
}

pub struct ParamTable {
    pub by_path: HashMap<ParamPath, SlotId>,   // not used on RT threads
    pub by_key: HashMap<ParamKey, SlotId>,     // ParamKey = 64-bit stable hash of canonical path
    pub metas: Box<[ParamMetaRt]>,             // per slot: type, range, smoothing (RT-safe, Copy)
    pub paths: Box<[ParamPath]>,               // per slot (for readback / OSC feedback)
}
```

In M0, `CompiledShow` carries only `stage` (PixelTable + PatchTable; no canvases, buffer sets, remap or kNN), two graph programs, the mixer program, the output plan and `params`; the other parts are empty placeholders (§24).

All parts are `Arc`, so an epoch that changes only one graph shares every other part with the previous epoch by pointer. **Invariant S1:** a CompiledShow is fully preallocated — Render never allocates to execute it.

### 7.5 Compile scheduling

* One compile in flight at a time. While compiling, newer dirty sets accumulate; when the job finishes, if more dirt exists, the next job starts immediately with the newest snapshot (**latest-wins coalescing**). Intermediate snapshots are never compiled.
* **Debounce:** structural dirt during an active gesture (e.g. dragging a prop in 3D, which changes pixel positions) compiles at most every `gesture_compile_interval` (default 33 ms) to keep the Compiler from thrashing; the final state always compiles.
* **Timeouts:** a compile exceeding `compile_warn_ms` (default 500 ms) emits `diag` warning; exceeding `compile_cancel_ms` (default 30 s) is cancelled cooperatively (stages check a cancel flag) and reported; the previous show keeps running.
* **Compile failure** (internal error or panic in compile code, caught with `catch_unwind`): previous show keeps running; `CompileFailed` diagnostic; the offending dirty set is retried once with full (non-incremental) compile; if that fails too, the engine stays on the last good show and marks the Document "uncompilable" in status.

### 7.6 Swap package and state carry-over

This section is **normative for the transport and ownership of node state** (ERRATA E2): the `ShowSwap` ring, Compiler-built fresh objects, the Graveyard (with its grace pool) and the epoch ack. 02 §8.5 plugs its state declarations, fingerprints and `migrate_into` into this protocol; it defines no second install path (no `InstallPackage` inside `CompiledShow`, no Render-side `HashMap`, no orphan retention on Render).

Node state (feedback textures, particle buffers, WASM instance memories, envelope followers, video decoder handles) is owned by Render in a `StateStore`, which is an **indexed array** (`Box<[Option<StateObj>]>`, index = position in the epoch's `StatePlan.keys`), never a hash map. The Compiler keeps a mirror of the **state plan** of the last published epoch, so it can compute carry-over without asking Render.

```rust
/// Stable identity of a piece of node state across compiles.
#[derive(Copy, Clone, Eq, PartialEq, Hash)]
pub struct StateKey {
    pub instance: GraphInstanceId, // 02 §4.2 owns the definition: hash(GraphOwner) — e.g. Clip{track, clip, voice},
                                   // Transition{track}, Insert{owner, insert: InsertId}, Modulator, Preview (ERRATA E9).
                                   // One name only: 01's former `InstanceKey` is this type.
    pub node: NodeId,              // derived NodeId for subgraph/converter nodes (02)
    pub slot: u16,                 // node-declared state slot index
    pub signature: u64,            // = 02's StateDesc fingerprint: resolution, format, capacity, node type version
}

pub enum StateObj {                         // 02 defines concrete variants; all Send, owned
    GpuTexture(wgpu::Texture, wgpu::TextureView),
    GpuBuffer(wgpu::Buffer),
    CpuBuf(Box<[f32]>),
    Wasm(Box<WasmInstanceState>),
    Custom(Box<dyn NodeState>),            // NodeState: Send + 'static; no Drop side effects that block
}

pub struct StatePlan {
    pub keys: Box<[StateKey]>,             // new index → key
    pub carry: Box<[(u32 /*old idx*/, u32 /*new idx*/)]>,
    pub reset: Box<[u32]>,                 // new indices that must be zero-initialized on first use (GPU clear pass)
}

pub struct ShowSwap {                      // moved through the swap ring (Box allocated on Control)
    pub show: Arc<CompiledShow>,
    pub state_plan: StatePlan,                 // 02's former InstallPackage plan maps onto this
    pub new_states: Box<[Option<StateObj>]>,   // len = keys.len(); Some for fresh (incl. grace-pool re-injections), None for carried
    pub migrations: Box<[(u32 /*old idx*/, u32 /*new idx*/)]>, // signature changed and node implements StateMigrate (02 migrate_into)
    pub pixel_remap: Option<PixelRemapJob>,    // TopologyVersion changed: per-pixel CPU state gather (ERRATA E14), below
    pub new_slots: Box<[SlotState]>,           // len = params.len(); doc values filled in
    pub slot_carry: Box<[(u32, u32)]>,         // (old slot, new slot) by ParamKey
    pub readback: Box<ReadbackBuffers>,        // sized for this epoch
    pub encoded: Option<Box<[EncodedBuffers; 3]>>, // replacement FrameOut buffers when the plan grew (§8.2)
    pub session_remap: SessionRemap,           // playing clip instances old → new (05)
    pub fade: SwapFade,                        // None (default) | CrossfadeMs(u16) for project switch
}

/// CPU backend per-pixel state remap on topology change (ERRATA E14). The destination buffers are
/// pre-allocated fresh by the Compiler; the gather index comes from 03's `PixelRemap`
/// (identity = (emitter, wire node), 03 §8.5).
pub struct PixelRemapJob {
    pub gather: Arc<PixelRemap>,               // new pixel index → Option<old pixel index>
    pub targets: Box<[(u32 /*new state idx*/, u32 /*old state idx*/)]>, // CpuBuf states to gather
}
```

**Carry-over rules:**

| Case | Behaviour |
|---|---|
| Same `StateKey` (instance, node, slot, signature) | Move object; effect continues seamlessly. |
| Same identity, different `signature` (e.g. feedback resolution changed) | Fresh object (pre-built by the Compiler). If the node implements `StateMigrate` (02), Render runs `migrate_into(old, &mut new)` as a one-shot GPU/CPU step on the first tick of the epoch (e.g. resample old texture into new); the old object is retired after that step. |
| Per-pixel CPU state, `TopologyVersion` changed | Render gathers old → new into the fresh pre-allocated buffer at swap time (`PixelRemapJob`), split across the render pool and bounded by pixel count; the old buffer is retired. Control never reads Render-owned buffers (T2). A `GeometryVersion`-only change needs no remap. |
| Key disappeared | Old object retired to the Graveyard, which holds it in the **state grace pool** (below). Render never retains orphans. |
| New key | Fresh object, pre-created by the Compiler (GPU resources are created on the Compiler thread; `wgpu::Device` is `Send + Sync`) — or, if the key is in the grace pool, the pooled object re-injected as a fresh entry. |
| Live slot values | Carried by `ParamKey`: `new.live_value/live_active/live_source/smoothed ← old` (and 06's `arr_overridden`) so performers' live values survive recompiles. |
| Playing clips | Carried by `ClipId` (05 `SessionRemap`); a removed clip that was playing stops with its fade-out. |

**State grace pool (Graveyard responsibility; implements 02's `STATE_GRACE`, ERRATA E2d).** Retired orphan state objects are kept by the Graveyard for `STATE_GRACE = 60 s` in a pool keyed by `StateKey`, instead of being dropped at once (so undo of a node deletion, or a quick A→B→A edit, restores effect state). The Compiler holds a read-only view of the pool's key set (published by the Graveyard over a non-RT channel). When the Compiler's next `StatePlan` references a pooled key, it asks the Graveyard to move the object into that compile's `new_states` as a "fresh" entry; it then travels through `ShowSwap` like any fresh object. Expired entries are dropped by the Graveyard. The pool is bounded (default 256 MiB of GPU+CPU state; oldest evicted first).

**Render-side swap (start of tick, allocation-free):**

```text
fn apply_swap(sw: Box<ShowSwap>):            // popped from swap ring; Box was allocated by Control
    let mut new_states = sw.new_states        // moved, no alloc
    for (o, n) in sw.state_plan.carry: new_states[n] = self.states[o].take()
    if let Some(job) = &sw.pixel_remap: pool.gather(job, &self.states, &mut new_states)  // bounded by pixel count
    for (o, n) in sw.migrations: self.pending_migrations.push_fixed((self.states[o].take(), n))  // migrate_into at step 4; old retired after
    for (o, n) in sw.slot_carry: copy live/smoothed fields old_slots[o] → sw.new_slots[n]
    let old_states = replace(&mut self.states, new_states)
    let old_slots  = replace(&mut self.rt.slots, sw.new_slots)
    let old_rb     = replace(&mut self.readback_bufs, sw.readback)
    let old_show   = replace(&mut self.show, sw.show)
    self.rt.epoch  = self.show.epoch
    retired_ring.push(Retired::Epoch{ show: old_show, states: old_states, slots: old_slots,
                                      readback: old_rb, swap_shell: sw /* emptied Box */ })
    epoch_ack.store(self.show.epoch, Release)
```

`Retired` is a plain enum moved by value into a preallocated `rtrb` ring (capacity 64). If the ring is full (Graveyard stalled), Render parks the item in a fixed 8-entry local overflow array; if that is also full it `mem::forget`s it and increments `leaked_retirements` (a bounded leak is preferable to a stall). Swaps are rare (≤ 30 Hz under gesture compile), so the ring never fills in practice.

**Invariant S2 (consistency, ERRATA E7):** `FrameOut.epoch` and `FrameOut.show` identify the epoch that **produced the bytes in `FrameOut.encoded`** — on the GPU path too, where readback completes 1–2 ticks later (§8.2, §8.4). Output activates its `pending_pkg` (installed earlier via `OutputCmd::InstallPlan`, 04 §10.7) exactly when it latches the first `FrameOut` with `FrameOut.epoch == pkg.epoch`; until then it keeps the previous package. `FrameOut.show` is used only for plan lookups; Output's runtime mutable state (sequence numbers, header templates, schedules) comes from the package. Hence there is never a mismatch between pixel layout and packet mapping, including at swaps.

**Invariant S3 (drop discipline):** no `Arc<CompiledShow>`, `StateObj`, `OutputRtPackage`, scan program, or wgpu resource has its *last* reference dropped on an RT thread. Control keeps a clone of every published show in `retire_list` until `epoch_ack ≥ next epoch` *and* Output has acknowledged (`output_epoch_ack`, C35) *and* no in-flight GPU readback still references it (§8.2). Graveyard performs the actual drops (Output retires old packages through `output_retired_ring`, C30). The ShowSwap ring plus epoch ack is the **only** state-install protocol in the engine (SC-4).

### 7.7 Project switch

`project.open` while running (M1+): load + migrate + compile the new Document on Workers/Compiler while the old show plays; then swap with `SwapFade::CrossfadeMs(n)` (default 0; `project.open {crossfade_ms}`), Render runs both shows during the fade (double cost; if over budget, fade degrades to a cut). Old Document and undo log are discarded after the swap (autosaved first).

---

## 8. Render and output thread contracts

### 8.1 Render tick (implementation of spine §5.4 steps)

```text
fn tick(k, frame_time):
    0.  if let Some(sw) = swap_ring.pop(): apply_swap(sw)              // SC-9
    1a. drain transport events (ControlEvent::Transport from C3/C4)    // SC-06-9: a Locate lands in this tick
    1b. transport advance (06 lux-show::transport): reads link_state (C18), midi_clock (C36),
        tc_io (C19) / tc_ltc (C29) — Render-side chase picks the active source — and audio_clock (C24);
        publishes transport_clock (C22)
    1c. arrangement process (06): ArrangementProgram cursors, writes arr_value/arr_active/env_* in slots,
        launches timeline clips, pushes capture_ring (C23, recording, M4)
    2.  drain the remaining control rings (ctl_to_render, io_to_render) + launch scheduling (05),
        using this frame's beat (snapshot.beat_at(), snapshot.time_sig); audio features latest (C13)
          - bounded: at most 4096 events per tick per ring; remainder next tick (counter)
    3.  modulation.eval(&show.modulation, &mut rt)                   // 05 — offsets via ModSink → 02 ModBlock; resolves slots
    4..6. backend.execute(&show, &mut rt, &mut states, frame_time)   // 02 graphs (incl. pending migrate_into), 05 mixer;
        step 6 ends with 05's master flash layer and strobe limiter (SC-05-4) → master Frame
    6b. if scan/test-pattern override active: replace the master Frame by the pattern program output (§5.4.1)
    7.  colour pipeline per output (04 / lux-color, two-pass kernel in Render, SC-04-2), into FrameOut.encoded
        (scan override uses the scan ColorProgram)
    8.  frame_bus.publish(k, epoch, frame_time)                      // triple buffer swap (§8.2); on GPU, when bytes are ready
        if readback due: write Readback; readback_buffer.publish()
        if preview subscribers: preview taps (GPU copy or CPU convert into preview triple buffer)
        stats_ring.push(FrameStats{..})                              // per-node timings (§17)
        rt_events → control (clip started/stopped at quantized boundaries, triggers, overloads)
```

This order is normative for all specs (ERRATA E19): 05 and 06 map their work onto steps 1a–2 exactly as above. Graph-produced modulation sources are therefore one frame late (SC-05-4).

Per-node fault isolation: each node evaluation on the CPU backend runs inside `catch_unwind` (requires `panic = "unwind"`, §19.4); a panicking node is **quarantined** (outputs black/last-good for the rest of the epoch) and an `RtEvent::NodeFault{instance, node}` is emitted. GPU-side failures (validation errors in user WGSL) are caught at compile time; runtime GPU errors surface through the wgpu error scope (polled off-thread) and quarantine at the next epoch.

### 8.2 FrameOut handoff

```rust
/// Written by Render, read by Output. Three preallocated instances in a triple buffer.
pub struct FrameOut {
    pub frame: FrameIndex,
    pub frame_time: MonoNs,       // presentation time
    pub epoch: Epoch,             // epoch that produced `encoded` (S2, ERRATA E7)
    pub show: Option<Arc<CompiledShow>>, // clone of that epoch's show (refcount bump only; no alloc) — Output uses it for plan lookups only
    pub encoded: EncodedBuffers,  // 04-defined: per output, post-colour-pipeline wire bytes (u8/u16), preallocated to plan max
    pub surfaces: SurfaceFrames,  // GPU texture handles for video outputs (03/04)
    pub flags: FrameFlags,        // LATE, DEGRADED, BLACK, FROZEN, GPU_HELD, GPU_BEHIND
}
```

* `triple_buffer::TripleBuffer<FrameOut>`: Render writes its back buffer and publishes; Output reads the latest. Neither blocks.
* Holding an `Arc<CompiledShow>` inside `FrameOut` means Output always has the plan matching the bytes. Arc clone/drop is atomic inc/dec; the *last* drop never happens here because of S3.
* EncodedBuffers are sized for the epoch's plan. When an epoch's buffers are larger than the current FrameOut capacity, the `ShowSwap` carries three replacement `EncodedBuffers` and Render swaps them in over the next three publishes (old ones retired).
* The colour pipeline runs in **Render** (SC-04-2 accepted; closes Q14): Output only latches, merges passthrough input, applies emergency overrides, patches headers and sends.
* **GPU colour path (ERRATA E7):** Render tracks in-flight readbacks in a fixed ring, each tagged with the producing `epoch` and a clone of its `Arc<CompiledShow>`. A `FrameOut` is published only when its bytes are mapped, carrying *that* epoch and Arc — never the epoch current at publish time. If a swap happens while readbacks are in flight, frames of the old epoch are still published (with the old Arc) before the first frame of the new epoch. The readback latency is stated in §4.5 (SC-11).

### 8.3 Output thread loop (contract; algorithm in 04)

```text
loop:
    t = next_device_deadline()
    sleep_until(t)
    ovr = overrides.load()                         // blackout / freeze / dim atomics (§16.2)
    if !ovr.freeze: frame = frame_bus.read_latest()  // else keep previous FrameOut
    if pending_pkg.epoch == frame.epoch:           // S2: activate exactly on the first frame of its epoch
        retire(pkg) via output_retired_ring; pkg = pending_pkg; output_epoch_ack.store(frame.epoch)
    for each job due at t:                         // 04 TimerQueue: device sends, sync, discovery/poll, TcGen
        Send(device):
            bytes = if ovr.blackout || !armed { zero/black template } else { frame.encoded[device] }
            encoder.pack_and_send(device, bytes, ovr.dim)  // non-blocking; EWOULDBLOCK → drop + count
            if frame carries a pattern id for device: stats.pattern_sent{id, mono_ns}  // scan/test pattern (§5.4.1)
            serial devices: write slot to serial_slots ring (C32) instead of a socket
        TcGen: encode Art-Net timecode / FPP multisync from transport_clock (C22) on the frame-rate grid (ERRATA E12)
    heartbeat.output.store(now)
    drain output_cmd_ring (arm/disarm, identify, enable device, InstallPlan, ReplaceSocket, TestPattern bookkeeping) — bounded
```

### 8.4 GPU on the Render thread

* The Render thread owns the `wgpu::Queue` submission for frame work. `queue.submit` and `device.poll(Maintain::Poll)` are non-blocking. VERIFY: wgpu `submit` may take internal locks shared with resource creation on the Compiler thread; contention is expected to be short but must be measured (telemetry `gpu_submit_ns`). If problematic, Compiler resource creation is batched and fenced to avoid overlapping Render's submit window.
* GPU→CPU readback (FrameOut encoded bytes for network outputs, GPU colour path, 04 M3+): ring of N=3 staging buffers, each tagged with its producing epoch and `Arc<CompiledShow>` (§8.2); `map_async` at tick k, consumed at tick k+1 or k+2 (adds ≤ 2 frames latency on GPU backend; configurable `gpu.readback_latency_frames`; stated in SC-11, §4.5). If not mapped in time → Output keeps the previously published FrameOut (flag `LATE`); a frame is never published with bytes from another epoch.
* **Fixed-latency delivery (master ring, N = 4):** the tick presents the download submitted exactly L ticks earlier (`gpu.readback_latency_frames`, adaptive L ∈ {1, 2}), not the newest completed one: with the newest-wins rule a GPU whose completion time hovers around one period alternates between 1 and 2 frames old, giving a held tick followed by two arrivals of which one is discarded. L starts at 1; a due download that has not completed raises it to 2 at once (counter `GpuTickStats::late`), and it returns to 1 after 600 ticks in which the 1-frame-old download was always complete. Completed downloads newer than the due one stay mapped for their turn. L carries over a recompile. Synchronous (offline) rendering presents its own tick's download.
* **Backpressure:** when every readback entry is still in flight (the GPU has not finished any of the last N submitted frames), Render records and submits **no GPU work** that tick (flag `GPU_BEHIND`; counter `GpuTickStats::behind`): the CPU side of the tick (mixer, modulation, CPU-evaluated instances) still advances, GPU-side state advances on the next submitted tick, and the newest completed download or the held frame (`GPU_HELD`) is used. Without it a GPU slower than the grid lets the queue grow until the driver blocks `submit` on Render, and each download waits behind the whole queue (measured on a paravirtual Metal device: 16 ms median submit, 4 fresh frames/s from the 3-entry ring). A pipelined Render hands the tick's finished command buffer to a per-device submit thread, which calls `queue.submit` and polls the device (map callbacks), so Render never waits in the driver; a tick that starts while the previous handoff has not reached the driver yet writes nothing to the queue and records nothing (same flag and counter: its queue writes would otherwise execute before that command buffer).
* **Device lost:** wgpu device-lost callback sets `gpu_lost` atomic. Render switches to "hold" (publishes last FrameOut with `DEGRADED`); Supervisor asks Control to recompile with `RenderBackendKind::Cpu` (if pixel count within CPU budget) or re-create the device; state that lived on the GPU is lost (fresh), live slot values and playing clips are carried.

---

## 9. Lock-free channel inventory

All RT-touching channels are preallocated at boot (or at swap) with fixed capacity. "Full" behaviour is defined per channel — never block on an RT side. **This is the single channel table for all specs** (ERRATA E20, E22): it absorbs the 04 (SC-04-4) and 06 (SC-06-3) additions. Numbers C1–C28 are kept stable (06 already cites C22–C28); C19 is redefined as `tc_io` and new channels are appended from C29. **Every channel has exactly one producer** (atomics that are explicitly latest-wins overwrites excepted, marked "atomic").

| # | Name | Type | Producer → Consumer | Payload | Capacity | Full policy (producer side) | Spec / milestone |
|---|---|---|---|---|---|---|---|
| C1 | `swap_ring` | `rtrb` SPSC | Control → Render | `Box<ShowSwap>` | 4 | Control waits for next drain (non-RT, ok); coalesces: if a newer swap is pending, the older one is retired directly by Control without reaching Render | 01 / M0 |
| C2 | `retired_ring` | `rtrb` SPSC | Render → Graveyard (Control in M0) | `Retired` enum (by value) | 64 | local overflow (8) → `mem::forget` + counter | 01 / M0 |
| C3 | `ctl_to_render` | `rtrb` SPSC | Control → Render | `ControlEvent` (Copy, ≤ 48 B) | 8192 | Control-side: retry next loop (Control may block briefly) | 01 / M0 |
| C4 | `io_to_render` | `rtrb` SPSC | IO → Render | `ControlEvent` | 8192 | drop newest + counter; **SetSlot coalescing** in IO: a per-slot "latest value" side table means only the newest value per slot is pending when the ring is congested | 01 / M2 |
| C5 | `api_live_to_control` | `crossbeam::channel` bounded MPSC | API tasks → Control | `ControlRequest` (cmd envelopes, live ops, queries) + `oneshot` reply | 4096 | async `send` awaits (API side is tokio; awaiting is fine); per-client fairness (§14.5) | 01 / M1 |
| C6 | `rt_events` | `rtrb` SPSC | Render → Control | `RtEvent` (Copy) | 4096 | drop + counter (state is recoverable from readback) | 01 / M0 |
| C7 | `frame_bus` | `triple_buffer` | Render → Output | `FrameOut` | 3 slots | n/a (latest-wins) | 01 / M0 |
| C8 | `readback` | `triple_buffer` | Render → Control (fan-out to API/IO) | `Readback` | 3 slots | n/a; Control copies at 30 Hz into an `ArcSwap<ReadbackSnapshot>` for multi-reader access | 01 / M1 |
| C9 | `preview_bus` | `triple_buffer` per tap kind | Render → Preview thread | `PreviewFrame` | 3 | n/a | 01 / M1 |
| C10 | `stats_ring` | `rtrb` SPSC | Render → Control (telemetry aggregator) | `FrameStats` (fixed-size, includes up to 64 node timings; overflow → "other") | 256 | drop newest + counter | 01 / M0 |
| C11 | `output_stats_ring` | `rtrb` SPSC | Output → Control | `OutputStats` (incl. `pattern_sent`) | 256 | drop + counter | 01, 04 / M0 |
| C12 | `audio_samples` | `rtrb` SPSC (per device) | cpal capture callback → Audio analysis | `f32` samples | 2 s at device rate | drop newest + xrun counter | 05 / M2 |
| C13 | `audio_features` | `triple_buffer` | Audio analysis → Render (and readback) | `AudioFeatures` (05) | 3 | n/a | 05 / M2 |
| C14 | `output_cmd_ring` | `rtrb` SPSC | Control → Output | `OutputCmd` (Arm/Disarm/Identify/EnableDevice/ReplaceSocket/`InstallPlan(Box<OutputRtPackage>)`/TestPattern bookkeeping; 04) | 256 | Control retries | 01, 04 / M0 |
| C15 | `overrides` | atomics (`AtomicU32`/`AtomicBool`) | anyone → Output, Render | blackout, freeze, master dim, armed | — | — (atomic) | 01 / M0 |
| C16 | `show` | `ArcSwap<CompiledShow>` | Control → IO, API, Preview (non-RT readers) | current show | — | — | 01 / M0 |
| C17 | `heartbeats` | atomics | each thread → Supervisor (one slot per thread) | `{last_tick: AtomicU64, last_ns: AtomicU64}` | — | — | 01 / M0 |
| C18 | `link_state` | `triple_buffer` | Link thread → Render | `LinkSnapshot` (05 §8.5) | 3 | n/a | 05 / M2 |
| C19 | `tc_io` | `triple_buffer` | IO → Render | `TcSnapshot` (06 §12.2) from MTC, Art-Net timecode, FPP | 3 | n/a | 06 / M4 |
| C20 | `compile_jobs` / `compile_results` | `crossbeam` bounded(1) / unbounded | Control → Compiler / Compiler → Control | jobs / outcomes | 1 / ∞ | latest-wins (Control holds pending dirt) | 01 / M1 |
| C21 | `log_ring` | lock-free MPSC of fixed records (`LogRecord { level, target_id: u16, ts, fmt_id: u32, args: [u64; 4] }`) | RT threads → log drain (Control) | structured log | 4096 | drop + counter | 01 / M0 |
| C22 | `transport_clock` | `triple_buffer` | Render → IO, Output (TcGen), Audio-out, API | `TransportClock` (06, Copy) | 3 | n/a | 06 / M2 (Output TcGen M4) |
| C23 | `capture_ring` | `rtrb` SPSC | Render → Control (Recorder) | `AutoCapture { slot, epoch, secs, value, flags }` (32 B) | 65 536 | drop newest + `capture_dropped`; lane marked lossy | 06 / M4 |
| C24 | `audio_clock` | `triple_buffer` | Audio-out callback → Render | `AudioClockSnapshot` | 3 | n/a | 06 / M4 |
| C25 | `audio_pcm` | `rtrb` SPSC | AudioFeeder (Worker) → Audio-out callback | f32 samples | 4 s at device rate | feeder waits (non-RT); underrun → silence + counter | 06 / M4 |
| C26 | `audio_seek` | atomic `u64` pair (target sample, generation) | Control or Render → AudioFeeder | seek request | 1 | overwrite (atomic, latest wins) | 06 / M4 |
| C27 | `seq_frames` | per active sequence: fixed slot ring + atomic head/tail | SeqPrefetch (Worker) → Render | decoded stored-channel frames | 2.5 s of frames | producer stops; RT `on_lost` | 06 / M3 |
| C28 | `seq_req` | atomic `u64` (frame, generation) per sequence | Render → SeqPrefetch | seek | 1 | overwrite | 06 / M3 |
| C29 | `tc_ltc` | `triple_buffer` | Audio analysis (LTC decoder) → Render | `TcSnapshot` | 3 | n/a | 06 / M4 |
| C30 | `output_retired_ring` | `rtrb` SPSC | Output → Graveyard | retired `OutputRtPackage`, sockets | 8 | local overflow → `mem::forget` + counter | 04 / M1 |
| C31 | `input_universes` | `triple_buffer` per referenced input universe (`InputUniverseBank`) | IO → Output | `InputFrame` (04 §14) | 3 | n/a | 04, 05 / M2 |
| C32 | `serial_slots` | SPSC latest-wins slot ring per serial device | Output → Serial writer | encoded serial frame | 2 | overwrite pending (latest wins) | 04 / M3 |
| C33 | `link_cmd_rt` | `rtrb` SPSC | Render → Link thread | `LinkCmd` (`RequestBeatAt`, `SetPlaying`, …; 05 §8.5) | 64 | drop + counter | 05 / M2 |
| C34 | `link_cmd_ctl` | `rtrb` SPSC | Control → Link thread | `LinkCmd` (`SetTempo`, `Enable`, `StartStopSync`) | 64 | Control retries | 05 / M2 |
| C35 | `output_epoch_ack` | atomic `u64` | Output → Control | last activated plan epoch | — | — (atomic) | 01, 04 / M0 |
| C36 | `midi_clock` | `triple_buffer` | IO → Render | `MidiClockSnapshot { bpm, beat_at, locked }` (05 §8.6) | 3 | n/a | 05 / M4 |
| C37 | `epoch_ack` | atomic `u64` | Render → Control | last applied show epoch | — | — (atomic) | 01 / M0 |
| C38 | `grace_pool_keys` | `crossbeam` (non-RT) | Graveyard → Compiler (requests back Compiler → Graveyard on a second channel) | state grace pool key set / re-injection requests (§7.6) | bounded 1024 | latest-wins snapshot | 01 / M1 |

```rust
#[derive(Copy, Clone)]
pub enum ControlEvent {
    SetSlot      { slot: SlotId, value: [f32; 4], smoothing_ms: f32, source: SourceTag, epoch: Epoch },
    SetSlotNorm  { slot: SlotId, norm: f32, source: SourceTag, epoch: Epoch },
    SetRelNorm   { track: u16, exposed_idx: u16, norm: f32, source: SourceTag, epoch: Epoch }, // 05 SC-05-7: focused-clip relative mapping
    ReleaseSlot  { slot: SlotId, epoch: Epoch },
    ReleaseAll,
    SetDocValue  { slot: SlotId, value: [f32; 4], epoch: Epoch },  // value-only fast path (§7.3), writes SlotState.doc_value
    Trigger      { slot: SlotId, epoch: Epoch },
    Transport(TransportEvent),        // Copy payload; ops defined by 06 §7.3; drained at step 1a
    Clip(ClipEvent),                  // 05 control payload { track_idx, clip_idx, quantize, velocity, source } — indices in current epoch.
                                      // Not the graph lifecycle events, which 02 names NodeEvent::{ClipLaunch, ClipRetrigger, ClipStop} (ERRATA E10)
    Scene(SceneEvent),
    Cue(CueOpRt),                     // 05 SC-05-7
    Perf(PerfEventRt),                // 05 SC-05-7: flash, solo/mute/cue toggles, auto-pilot, back-to-arrangement
    Crossfader(f32),
    SetRate { hz: f32 },
    Scan(ScanEventRt),                // §5.4.1: install/clear scan or test-pattern override (program moved via swap-style install)
    Panic,
    MidiRaw { port: u8, bytes: [u8; 3], ts: MonoNs }, // for nodes consuming raw MIDI (05)
}
// Size check (CI): size_of::<ControlEvent>() <= 48 and ControlEvent: Copy (SC-05-7).
```

**Epoch tagging:** every slot-addressed event carries the epoch in which the slot index was resolved. Render discards events whose epoch ≠ current epoch *unless* it can remap via the swap's `slot_carry` table (kept for one epoch). Hence a fader move racing with a recompile is never applied to the wrong parameter.

---

## 10. Control protocol (WebSocket)

### 10.1 Transport and framing

* Endpoint: `ws[s]://host:7700/ws`. WebSocket subprotocol: `luxgraph.v1` (major version in the subprotocol; minor negotiated in `hello`).
* **Text frames:** UTF-8 JSON, **JSON-RPC 2.0** messages (requests, responses, notifications). Batches (JSON arrays) are allowed.
* **Binary frames:** streams (§10.8) with a fixed header.
* Max text message: 16 MiB (configurable); max binary message server → client: 32 MiB; client → server binary: only for `asset.upload` chunks (§10.10).
* Ping/pong: WebSocket ping every 5 s from server; 3 missed pongs → disconnect. Clients may send `sys.ping` for RTT measurement.

Why JSON-RPC 2.0: standard request/response/notification semantics, existing tooling, and it is the same base framing as MCP (§13), so the engine shares parsing, error codes and method dispatch between `/ws` and `/mcp`.

### 10.2 Handshake and versioning

First message from client must be `session.hello` within 5 s; otherwise close with code 4401.

```jsonc
// client → server
{ "jsonrpc": "2.0", "id": 1, "method": "session.hello", "params": {
    "protocol": { "major": 1, "minor": 3 },
    "client":   { "name": "lux-studio", "version": "0.4.0", "kind": "studio", "instance": "01JF...ULID" },
    "auth":     { "token": "…" },                      // or { "pairing_code": "482913" } (§15.3)
    "resume":   { "session": "01JF...", "last_seq": 1182, "doc_rev": 5531 }, // optional reconnect
    "features": ["patches.v1", "binary.v1", "presence"]
}}
// server → client
{ "jsonrpc": "2.0", "id": 1, "result": {
    "session": "01JF...", "client_id": 17,
    "server": { "name": "lux-engine", "version": "0.4.2", "build": "git:abc123", "os": "linux-aarch64" },
    "protocol": { "major": 1, "minor": 2 },            // min(client.minor, server.minor)
    "role": "editor", "permissions": ["doc.edit","live.*","project.save"],
    "features": ["patches.v1","binary.v1","presence"],  // intersection
    "doc_rev": 5531, "show_epoch": 204,
    "resume": "ok" | "resync_required",
    "limits": { "max_text": 16777216, "max_subs": 64, "rate": { "cmd_per_s": 500, "live_per_s": 2000 } }
}}
```

**Version rules:**

| Situation | Behaviour |
|---|---|
| Major mismatch | Error `-32013 VersionMismatch` with server's supported majors; close 4426 |
| Client minor > server minor | Negotiated down; client must not use newer methods (server rejects them with `-32601`) |
| Client minor < server minor | Server avoids sending newer notification kinds/fields that are not marked "additive-safe" |
| Additive changes (new optional fields, new notification topics opt-in via `sub.add`) | minor bump |
| Removing/renaming fields, changing semantics | major bump; server supports N and N−1 majors for one release cycle |

Schema source of truth: Rust types in `lux-api::proto` derive `specta::Type` (TS generation into `apps/studio/src/gen/proto.ts`) and `schemars::JsonSchema` (published at `GET /api/v1/schema` and via `schema.get`). A CI check fails if generated TS differs from committed TS. Additional generated TS artefacts (07 R7): `compat.ts` (02 §3.5 port compatibility matrix), `curves.ts` (golden vectors for `ParamMeta.curve` normalize/denormalize) and `ConverterKind` glyph metadata.

### 10.3 Method catalogue

All methods: JSON-RPC request with `params` object. **R** = required permission (§15.2).

| Method | Params | Result | R |
|---|---|---|---|
| `session.hello` | §10.2 | §10.2 | — |
| `session.bye` | `{}` | `{}` | — |
| `session.set` | `{ mode?: "edit"\|"show", name?, strict? }` | `{}` | any |
| `sys.ping` | `{ t }` | `{ t, server_ns }` | any |
| `sys.status` | `{}` | `EngineStatus` + threads + devices summary | read |
| `sys.config.get` / `sys.config.set` | `{ key? }` / `{ key, value }` | value / `{ restart_required }` | read / admin |
| `sys.logs` | `{ since?, level?, limit? }` | `LogRecord[]` | read |
| `sys.shutdown` | `{ on_exit? }` | `{}` | admin |
| `schema.get` | `{ part?: "commands"\|"proto"\|"document" }` | JSON Schema | read |
| `doc.snapshot` | `{ paths?: string[] }` | `{ rev, doc: <canonical JSON> \| { path: value } }` | read |
| `doc.get` | `{ path, depth? }` | `{ rev, value }` | read |
| `doc.query` | `{ select: Query }` (§10.6) | `{ rev, items }` | read |
| `cmd.apply` | `CommandEnvelope` (minus `client`) | `ApplyResult` | per-command |
| `cmd.validate` | `{ commands, compile?: bool }` | `{ ok, errors, diagnostics, dirty }` | read |
| `txn.begin` / `txn.commit` / `txn.abort` | `{ label }` / `{ txn }` / `{ txn }` | `{ txn }` / `{ undo_entry }` / `{ reverted, unreverted }` | doc.edit |
| `undo` / `redo` | `{ scope?: "global"\|"mine" }` | `{ rev, entry }` | doc.edit |
| `history.list` / `history.jump` | `{ limit? }` / `{ entry }` | entries / `{ rev }` | read / doc.edit |
| `gesture.begin` | `{ gesture, paths: ParamPath[] }` | `{ owned: bool[], preempted: ClientId[] }` | live.set |
| `gesture.end` | `{ gesture, commit: bool, final?: {path: Value} }` | `{ undo_entry? }` | live.set (+doc.edit if commit) |
| `live.set` | `{ path, value, smoothing_ms? }` or `{ items: [...] }` | `{}` (or notification-style, no id) | live.set |
| `live.release` | `{ path? , scope? }` | `{}` | live.set |
| `live.trigger` | `{ path }` | `{}` | live.set |
| `live.capture` | `{ scope?, label? }` | `{ undo_entry, count }` | doc.edit |
| `transport.*` | one method per `TransportOp` variant defined by 06 §7.3 (play, stop, continue, locate, bpm, tap, nudge, loop, punch, record, source, chase, back_to_arrangement); params mirror the variant; optional `at_ns` | `{}` | live.transport |
| `clip.launch` / `clip.stop` / `scene.launch` / `scene.stop_all` | ids, `quantize?: Quantize` | `{ scheduled_at_beats }` | live.launch |
| `cue.go` / `cue.back` / `cue.goto` | `{ list, cue? }` (05) | `{}` | live.launch |
| `perf.flash` | `{ target, on }` (05) | `{}` | live.set |
| `autopilot.set` | `{ track?, mode, spec? }` (05) | `{}` | live.launch |
| `input.key` | `{ key, down }` — keyboard as a mapping source (05) | `{}` | live.set |
| `mapping.learn.begin` / `mapping.learn.end` | `{ target: ParamPath \| Action }` / `{ commit: bool }` (05) | `{ mapping? }` | doc.edit |
| `mapping.devices` | `{}` — connected MIDI/HID devices, matched profile, activity counter (07 R16; payload 05) | `[Device]` | read |
| `output.arm` / `output.disarm` / `output.blackout` / `output.freeze` / `output.dim` | | `{}` | live.output (blackout: any authenticated non-viewer; see §15.2) |
| `output.identify` | `{ controller, port?, target?: {prop} \| {fixture}, pattern, duration_s? }` (07 R10) | `{}` | live.output |
| `output.test_pattern` | `TestPatternRequest { controller, port?, pattern: TestPattern, on, confirm? }` (07 R10; enum owned by 04) | `{}` | live.output (`FullWhite` needs confirm token) |
| `scan.begin` / `scan.frame` / `scan.end` | `ScanMode { program, devices }` (04; used by 08 camera mapping) | `{ scan }` | scan.run (refused under show lock; cleared by blackout/panic) |
| `panic` | `{}` | `{}` | live.output |
| `sub.add` / `sub.remove` | `{ topic, filter?, rate_hz? }` / `{ sub }` | `{ sub }` | read |
| `stream.open` / `stream.close` / `stream.update` | §10.8; `stream.update { force_keyframe: true }` (07 R3) | `{ stream_id }` | read |
| `graph.types` | `{ graph, instance?: GraphOwner }` → resolved port types/rates/latency (07 R8; payload 02) | `{ ports, epoch }` | read |
| `stage.pixel_geometry` | `{ topo, geom, fields }` → `LXPG` blob (also REST; 07 R2; payload 03) | binary | read |
| `arrangement.audio.peaks` | `{ from, to, buckets }` → f32 min/max pairs (07 R15; payload 06) | | read |
| `project.new` / `open` / `save` / `save_as` / `close` / `recover` / `list_recent` | paths/options | status | project.* |
| `asset.upload.begin` / `.chunk` / `.end` | §10.10 | `{ asset_id, hash }` | doc.edit |
| `catalog.nodes` | `{ filter? }` | node type descriptors (02) | read |
| `params.list` | `{ prefix?, live_only? }` | `[{ path, meta }]` | read |
| `presence.set` | `{ selection?: DocPath[], view?, cursor? }` | `{}` | any |
| `approval.respond` | `{ request, approve: bool }` | `{}` | admin/editor (§13.6) |
| `branch.create` / `branch.apply` / `branch.discard` / `branch.diff` | §13.5 | | doc.edit (M5) |

`live.set` may be sent as a JSON-RPC **notification** (no `id`) for fire-and-forget fader streams; errors are then reported asynchronously via `client.error` notification at most once per second per path.

### 10.4 Notifications (server → client)

Delivered only for subscribed topics (`sub.add`), except `engine.status`, `client.error`, `gesture.preempted`, `approval.request`, which are always delivered to eligible clients.

| Topic | Payload | Rate | Delivery class |
|---|---|---|---|
| `doc.patch` | `{ rev, base_rev, origin: PatchOrigin {client, kind: ClientKind, label, seq?}, ops: PatchOp[] }` — `seq` is the originating envelope's seq, sent to the originating client (07 R1) | per batch, coalesced to ≤ 60/s | **reliable** |
| `doc.reset` | `{ rev, reason }` → client must call `doc.snapshot` | rare | reliable |
| `history.changed` | `{ can_undo, can_redo, top_label, top_origin }` | per change | reliable |
| `diag` | `{ epoch, rev, diagnostics: Diagnostic[] }` (full replace per epoch) | per compile | reliable |
| `ctl.slots` | `{ epoch, slots: [{slot, path}] }` (or delta vs previous epoch) | per epoch | reliable |
| `live.state` | transport (play state, bpm, bar.beat, `beat` as f64, `at_ns` = engine `MonoNs` of the snapshot frame — 07 R5), session grid state (playing/queued/stopped per slot, incl. 05's `follow_due_beat`/`pending_kind`), live overrides list | on change, ≤ 30/s | latest-wins |
| `stage.layout` | `StageLayout { epoch, topo_version, geom_version, len, emitter_count }` (07 R2) | per epoch | reliable |
| `telemetry.layout` | `TelemetryLayout { epoch, instances: [{ idx, owner: GraphOwner, graph, nodes, kernels }] }` (07 R9) | per epoch | reliable |
| `mapping.takeover` | `{ items: [TakeoverItem { mapping, path, hw_norm, engaged, source }] }`, filter `{paths}` (07 R13; payload 05) | ≤ 15/s | latest-wins |
| `engine.status` | `EngineStatus` (incl. active test overlays / scan mode) | on change + 1/s | latest-wins |
| `health` | per thread/device health (§17) | 2/s | latest-wins |
| `telemetry` | `TelemetrySummary` | client-chosen ≤ 10/s | latest-wins |
| `log` | `LogRecord[]` | batched, ≤ 10/s | lossy with `dropped` count |
| `devices` | discovery and device health changes (04) | on change | reliable |
| `presence` | `{ clients: [{id, name, kind, role, selection, view, gestures}] }` | on change, ≤ 10/s | latest-wins |
| `gesture.preempted` | `{ gesture, path, by: ClientId }` | event | reliable |
| `approval.request` | §13.6 | event | reliable |
| `client.error` | `{ method, path?, error }` | ≤ 1/s per key | lossy |

### 10.5 Document patches

* Patches use **RFC 6902 JSON Patch** operations against the **canonical JSON view** of the Document (the same JSON as the project files' logical content, but as one tree rooted at `/`, IDs as object keys for maps, arrays for ordered collections).
* Granularity: from `Change` records: `Upsert{path}` → `replace` (or `add` if new) with the current serialized value at `path` (entity- or field-level, whichever the handler declared); `Remove` → `remove`; list ops → `add`/`remove`/`move` on array indices.
* JSON Pointer escaping per RFC 6901 (`~0`, `~1`); our keys never contain `/` or `~` except user-provided names, which are values, not keys.
* Each `doc.patch` carries `base_rev` and `rev` (`rev = base_rev + 1`, or larger when coalesced batches are merged). A client whose local rev ≠ `base_rev` must request `doc.snapshot` (gap detection).
* **Filtering:** `sub.add {topic: "doc.patch", filter: {prefixes: ["/stage", "/tracks/01J…"]}}`: server drops ops outside prefixes but still advances rev (filtered patches carry `"filtered": true` so clients don't misdetect gaps).
* **Server-side coalescing:** if a client's outbound queue holds ≥ 2 unsent `doc.patch` messages, they are merged (concatenate ops; later `replace` on the same path supersedes earlier) before sending.

**Invariant P1:** for every client subscribed without filter, `apply(snapshot@r0, patches r0→rN) == snapshot@rN` (property-tested, §23.3).

### 10.6 Queries

```rust
pub struct Query {
    pub from: DocPath,                     // e.g. "/stage/props"
    pub r#where: Option<Predicate>,        // { field, op: Eq|Ne|Lt|Gt|Contains|HasTag|Matches, value }
    pub fields: Option<Vec<String>>,       // projection
    pub limit: Option<u32>,                // default 500, max 10 000
    pub cursor: Option<String>,
}
```

Queries run on the Control thread against the live Document (they are reads; cost bounded by `limit`) or, for expensive ones (> 10 000 entities scanned), against an O(1) snapshot on a Worker.

### 10.7 Delivery, backpressure and lag

Each client connection has an **outbound scheduler** with three queues:

| Queue | Contents | Bound | Overflow |
|---|---|---|---|
| Reliable | responses, `doc.patch`, `diag`, `ctl.slots`, `devices`, … | 8 MiB or 10 000 msgs | client marked **lagging**: queue cleared, `doc.reset{reason:"lag"}` sent; client resyncs via snapshot |
| Latest-wins | `live.state`, `engine.status`, `presence`, `telemetry`, `health` | 1 per topic | replace pending |
| Streams (binary) | preview frames, meters, values | 2 frames per stream | drop oldest (stream `seq` gap visible to client) |

Send order priority: responses > reliable > latest-wins > streams. A slow client never affects other clients or the Control thread (the Control thread hands messages to a per-client tokio task via a bounded channel; full → the client is marked lagging, Control never awaits).

### 10.8 Binary streams

Opened via `stream.open`:

```jsonc
{ "method": "stream.open", "params": {
    "kind": "pixels",                       // pixels | surface | node_tap | values | meters | audio | telemetry_frames
    "rate_hz": 30,
    "params": { "tap": "master", "format": "rgb8", "range": [0, 100000], "decimate": 1,
                "encoding": "raw" | "lz4" | "delta_lz4", "max_kbps": 40000 }
}}
→ { "stream_id": 3 }
```

**Header** (little-endian, 32 bytes):

| Offset | Size | Field | Notes |
|---|---|---|---|
| 0 | 4 | magic | ASCII `LXB1` |
| 4 | 1 | kind | 1 pixels, 2 surface, 3 node_tap, 4 values, 5 meters, 6 audio, 7 telemetry_frames |
| 5 | 1 | flags | bit0 keyframe, bit1 lz4, bit2 delta (vs previous keyframe), bit3 last-chunk, bit4 frozen/blackout indicator |
| 6 | 2 | stream_id | |
| 8 | 4 | seq | per stream, wraps |
| 12 | 4 | epoch (low 32 bits) | lets clients match `ctl.slots` / pixel layout |
| 16 | 8 | frame_time_ns | engine `MonoNs` of the frame |
| 24 | 4 | payload_len | bytes after header |
| 28 | 2 | chunk_index | large frames split into ≤ 1 MiB chunks |
| 30 | 2 | chunk_count | |

**Payloads:**

| Kind | Payload |
|---|---|
| pixels | `u32 first_pixel, u32 count, u8 format (1 rgb8, 2 rgb565, 3 rgbw8, 4 rgb16f), u8 tap (0 master-linear→sRGB8, 1 post-pipeline wire values, 2 track N, 3 output_light — 07 R4: per-pixel emitted light after the colour pipeline as linear display RGB (`rgb16f`) or sRGB8, computed by Render's colour pass only when subscribed), u16 decimate`, then pixel data in PixelTable order. `delta` frames XOR against last keyframe before lz4; keyframe every 2 s, on epoch change, or on `stream.update {force_keyframe}`. |
| surface / node_tap | `u16 w, u16 h, u8 codec (1 rgba8 raw, 2 jpeg, 3 webp, 4 h264 — Annex B, baseline/constrained, I-frame every 2 s, negotiated by client feature `video.h264`; 07 R6, M3+), u8 quality, …` then image bytes. `node_tap` params: `{graph, instance?: GraphOwner, node, port, preview: {thumb: [w,h]} \| "scalar", rate_hz}`; with no running instance the engine creates a budgeted `GraphOwner::Preview{session}` instance, released on close (07 R14). |
| values | `u32 count` then `count × (u32 slot, f32 v0)` for changed scalar slots since last send (plus a keyframe with all slots every 2 s); vector slots use kind-specific extension `u32 slot | 0x8000_0000, 4×f32` |
| meters | fixed layout per epoch, described by a `meters.layout` JSON notification (track/bus ids → offsets), then `f32[]` |
| audio | `u16 bands, f32 rms, f32 onset, f32 beat_phase, f32 bpm, f32[bands]` |
| telemetry_frames | per-frame `FrameStats` binary (for timeline profilers in Studio) |

**Production:** the Preview thread reads `preview_bus` (Render only fills taps that have subscribers — an atomic subscriber bitmask per tap), converts (linear f16 → sRGB8 with a LUT; GPU path does the conversion in a compute pass and reads back a small staging buffer), encodes (lz4_flex), and fans out to each subscribing connection at its own `rate_hz` (decimation by frame skipping). One conversion is shared by all subscribers with identical params.

**Remote bandwidth control:** if a connection's measured throughput (bytes acked per second via TCP backpressure on the socket) is below the stream's demand, the stream steps down automatically: rate → 15 Hz → decimate ×2 → rgb565, and steps back up after 10 s of headroom. `stream.update` lets clients change params.

### 10.9 Reconnect and resume

* `resume: { session, last_seq, doc_rev }` in `hello`. If the session is known (kept 60 s after disconnect) and the server still has all patches since `doc_rev` in its **patch history ring** (last 2 000 revs or 16 MiB), the server replays missing `doc.patch` messages and re-establishes subscriptions and streams (`resume: "ok"`). Otherwise `resume: "resync_required"`.
* Command idempotency: a client retransmits unacknowledged `cmd.apply` with the same `seq`; dedupe returns the original result.
* Gestures open at disconnect: see §6.6.

### 10.10 Asset upload

Large assets (video, images, audio) go over HTTP (`POST /api/v1/assets`, §11) preferably. Over WS: `asset.upload.begin {name, size, sha256, mime}` → `{upload_id, chunk_size}`; binary frames with kind `0x80` (upload chunk) carrying `upload_id` in the stream_id field and `chunk_index`; `asset.upload.end` → server verifies sha256, stores content-addressed in `assets/`, returns `AssetId`. Then the client issues `Command::Asset(Register)` (so the registration is undoable; the bytes stay in the store until GC on save).

---

## 11. REST/HTTP

Served by the same `axum` server as `/ws` and `/mcp` on port 7700 (configurable). All JSON bodies use the same Rust types as the WS protocol. Authentication: `Authorization: Bearer <token>` (§15). No cookie auth on API routes (CSRF-immune by construction).

| Method & path | Purpose | Auth |
|---|---|---|
| `GET /api/v1/health` | `{ status: "ok"\|"degraded"\|"safe_mode", uptime_s }` — for load balancers/systemd/monitoring. Unauthenticated, reveals nothing else. | none |
| `GET /api/v1/status` | `EngineStatus` + thread/device summary | read |
| `GET /api/v1/schema` / `/api/v1/openapi.json` | JSON Schema of protocol and commands; OpenAPI 3.1 for REST | none (configurable) |
| `GET /api/v1/doc?path=/stage/props&depth=2` | `doc.get` | read |
| `POST /api/v1/doc/query` | `doc.query` | read |
| `POST /api/v1/commands` | body `CommandEnvelope` (`seq` optional; `Idempotency-Key` header supported) | per-command |
| `POST /api/v1/undo` / `/redo` | | doc.edit |
| `GET /api/v1/params?prefix=/tracks` | list params with metadata | read |
| `GET /api/v1/params/{*path}` | current resolved value + doc value + live flag | read |
| `PUT /api/v1/params/{*path}` | body `{ "value": … , "mode": "live"\|"doc" }` (live default) | live.set / doc.edit |
| `POST /api/v1/transport/{op}` | one route per 06 §7.3 `TransportOp` (play, stop, continue, locate, bpm, …) | live.transport |
| `POST /api/v1/clips/{clipId}/launch`, `/scenes/{sceneIdOrIndex}/launch` | | live.launch |
| `POST /api/v1/output/{arm\|disarm\|blackout\|unblackout\|freeze\|unfreeze}` | | live.output |
| `POST /api/v1/panic` | | live.output |
| `POST /api/v1/project/{open\|save\|save_as\|new}` | | project.* |
| `POST /api/v1/assets` | multipart or raw body with `X-Lux-Sha256`; streaming to disk on a blocking task | doc.edit |
| `GET /api/v1/preview/pixels.png?w=..` | one-shot preview image (2D canvas or stage top view) | read |
| `GET /api/v1/preview/frame.bin` | one-shot raw pixel frame (same payload as stream kind 1) | read |
| `GET /api/v1/stage/pixel-geometry?topo&geom&fields=pos,emitter,flags,pos_local` | `LXPG` blob (07 R2; layout owned by 07/03) | read |
| `GET /metrics` | Prometheus text exposition (§17.4) | read (or `metrics.public=true`) |
| `POST /api/v1/pair` | pairing code → token (§15.3) | pairing code |
| `GET /` and static | Studio web build (if `--web-ui` / bundled) | none for static files; app then authenticates |
| `GET /ws`, `POST\|GET\|DELETE /mcp` | upgrade / MCP transport | §15 |

HTTP status mapping from `LuxError` in §21. All mutating REST calls are thin wrappers that build the same `ControlRequest` and go through the same Control-thread path as WS (no second code path).

---

## 12. OSC address tree

### 12.1 Transport

* UDP listener on `osc.port` (default **7701**, see SC-8), bound to `osc.bind` (default `127.0.0.1`; LAN requires explicit config, §15). Optional TCP with SLIP framing (OSC 1.1 style) on the same port number — VERIFY demand; M3.
* Parsing with `rosc` on the IO thread. Supports OSC 1.0 messages and bundles; type tags `i f d s T F N I h`(int64)` b`(ignored blobs except where noted).
* Pattern matching per OSC 1.0: `?`, `*`, `[abc]`, `[!a-z]`, `{foo,bar}`; patterns are matched against the **alias trie** (below); a wildcard can match at most `osc.max_fanout` (default 4096) targets.
* **Bundles with timetags:** timetag `1` (immediate) → apply now. A future timetag (NTP-format, converted from wall clock to `MonoNs`) → scheduled in a fixed-capacity timer wheel on the IO thread (capacity 4096) and applied at that time (±1 ms). Past timetags → apply now. VERIFY wall↔mono conversion accuracy (requires sender clock sync; we document "best effort").

### 12.2 Address forms

The tree is **generated from the `ParamRegistry`** of the current CompiledShow plus fixed control endpoints. Three equivalent address forms for each parameter:

| Form | Example | Stability | Use |
|---|---|---|---|
| Canonical (ID) | `/lux/tracks/01JF4Z…/mixer/opacity` | permanent | scripts, generated templates |
| Name alias | `/lux/track/drums/mixer/opacity`, `/lux/track/drums/clip/strobe-fast/graph/node/hue/params/speed` | while names are unique (slugified: lowercase, `[a-z0-9-]`, collisions → alias not generated, `diag` warning) | humans, TouchOSC |
| Index alias | `/lux/track/1/opacity`, `/lux/track/1/clip/3/launch`, `/lux/scene/2/launch` | follows layout order (1-based) | grid controllers, TouchOSC templates |

Fixed control endpoints (index/name variants analogous):

| Address | Args | Effect |
|---|---|---|
| `/lux/transport/play` `/stop` `/continue` | none or `T`/`i 1` | transport |
| `/lux/transport/bpm` | `f` | set BPM |
| `/lux/transport/tap` | none | tap tempo |
| `/lux/track/{t}/clip/{c}/launch` | optional `f` velocity; `i 0` = release (gate mode) | launch |
| `/lux/track/{t}/stop` | | stop track |
| `/lux/scene/{s}/launch` | | launch scene |
| `/lux/crossfader` | `f` 0..1 | crossfader |
| `/lux/macro/{m}` | `f` | macro value |
| `/lux/output/blackout` | `T`/`F` or `i` | blackout on/off |
| `/lux/output/master` | `f` 0..1 | emergency master dim (override atomic, §16.2); the grand master is the param `/lux/master/intensity` |
| `/lux/panic` | none | panic (if `osc.allow_panic`) |
| `/lux/query` | `s address-pattern` | reply with current values (see below) |
| `/lux/subscribe` / `/lux/unsubscribe` | `s pattern, i port?` | feedback subscription |

### 12.3 Value semantics

* Default: values are in **native units** of the param (`ParamMeta.range`), e.g. BPM 128.0, hue degrees 0–360.
* Suffix `/norm`: 0..1 normalized through `ParamMeta.curve` (TouchOSC faders): `/lux/track/1/opacity/norm 0.5`.
* Type coercion: `i`→f32, `T/F`→bool, `s` → enum variant by name; vectors/colors accept 2–4 floats; wrong arity → ignored + `osc_errors` counter (rate-limited log).
* Writes are **LiveOps** (`SetLive`), never Document commands, so OSC never pollutes undo history. A per-mapping option `osc.doc_writes = true` exists for scripted setups (coalesced, §6.6 rule 3).

### 12.4 Query and feedback

* A message to a param address with **no arguments** is a query: the engine replies to the sender's IP:port with the same address and the current resolved value (from readback).
* `/lux/subscribe s:"/lux/track/*/opacity" i:9000` registers the sender (IP, port 9000 or source port) for change feedback at ≤ `osc.feedback_hz` (default 30 Hz), sent from the IO thread by diffing the readback snapshot for subscribed slots (deadband 1e-4). Subscriptions expire after `osc.subscription_ttl` (default 10 min) unless renewed; max 32 subscribers.

### 12.5 Regeneration

The alias trie is rebuilt on the Compiler thread for every epoch whose `ParamTable` or names changed, and published inside `CompiledShow.mappings` (`OscTrie`). IO resolves addresses against the trie in O(path length) without allocation (pre-interned segments; `rosc` decoding into a reusable buffer — VERIFY `rosc` decode allocation behaviour; if it allocates `String`s per message we accept it on the IO thread (non-RT) but keep it out of Render). A generated **TouchOSC/Open Stage Control layout export** and a machine-readable tree (`GET /api/v1/osc/tree`) are produced from the same trie.

---

## 13. MCP server surface (protocol level)

08 specifies how AI features use this surface; 01 specifies the protocol, transport, tools, resources and safety controls.

### 13.1 Transports

| Transport | Endpoint | Notes |
|---|---|---|
| Streamable HTTP | `POST/GET/DELETE http://host:7700/mcp` | Per MCP spec (target protocol revision **2025-06-18** or newer — VERIFY the latest stable revision at implementation time and support version negotiation via `initialize.protocolVersion`). SSE streaming for long tool calls and server notifications. `Mcp-Session-Id` header session handling. |
| stdio | `lux-engine mcp [--connect http://127.0.0.1:7700] [--token-file …]` | Bridge process for MCP hosts that spawn servers. Forwards JSON-RPC to `/mcp`. If no engine is running and `--spawn` is given, starts one. |

Security per MCP spec for HTTP: validate `Origin` on every request (reject non-allowlisted origins — DNS-rebinding protection), bind to loopback by default, require bearer token (§15). VERIFY: MCP's authorization spec expects OAuth 2.1 for remote HTTP servers; we support static bearer tokens (agent tokens) in v1 and treat OAuth as an open question (§27).

### 13.2 Design principles

1. **Few, coarse tools; schema on demand.** The command enum's full JSON Schema is large; listing one tool per command variant would flood the agent's context. Tools take generic `Command[]` payloads, and agents fetch detailed schema for the command kinds they need via `lux_schema` or resources.
2. **Same path as every client:** each MCP session is a normal `Client` with `kind: ClientKind::Agent` (`SourceTag::Agent` on its live ops), role `agent` (or as configured), its own undo scope, its own rate limits, visible in `presence`.
3. **All mutations are labelled and grouped.** Every `lux_apply` call is one undo entry labelled `"AI: <label>"`; a multi-call agent plan uses `lux_txn_begin/commit`.
4. **Preview before commit:** `dry_run`/`validate` returns compile diagnostics; branches (M5) allow full preview of an alternative Document.

### 13.3 Tools

| Tool | Input (sketch) | Output | Permission |
|---|---|---|---|
| `lux_overview` | `{}` | project summary: counts, tracks, scenes, props, outputs, current state, diagnostics count | read |
| `lux_query` | `Query` (§10.6) or `{ path, depth }` | JSON items | read |
| `lux_search` | `{ text, kinds?: [...], limit? }` | ranked entity refs (id, kind, name, path) | read |
| `lux_schema` | `{ command_kinds?: string[], node_types?: string[] }` | JSON Schemas / node descriptors | read |
| `lux_catalog_nodes` | `{ filter?, category? }` | node types with ports and params (02) | read |
| `lux_validate` | `{ commands: Command[], compile: true }` | errors + compile diagnostics + dirty summary | read |
| `lux_apply` | `{ commands: Command[], label: string, base_rev?: u64, dry_run?: bool }` | `ApplyResult` (+ created ids) | doc.edit |
| `lux_txn_begin` / `lux_txn_commit` / `lux_txn_abort` | `{ label }` / `{ txn }` | | doc.edit |
| `lux_undo` | `{ scope: "mine" (default) }` | | doc.edit |
| `lux_params` | `{ prefix, live_only? }` | params with metadata and current values | read |
| `lux_set_live` | `{ items: [{ path, value, smoothing_ms? }] }` | | live.set |
| `lux_transport` | `{ action, value? }` | | live.transport |
| `lux_launch` | `{ clip? , scene?, stop_track? }` | scheduled beat | live.launch |
| `lux_preview` | `{ view: "stage_top"\|"stage_front"\|"canvas", canvas?, size?, at?: "now" }` | MCP `image` content (PNG) + text caption | read |
| `lux_diagnostics` | `{ since_rev? }` | compile diagnostics, node faults, device health | read |
| `lux_branch_create` / `_apply` / `_discard` / `_diff` | §13.5 | | doc.edit (M5) |

Not exposed to agents by default: `output.arm/disarm`, `panic`, `project.open/close`, `sys.config.set`, `sys.shutdown`, `scan.*`. They can be enabled per agent token (`agent.allow = [...]`), and always pass through approval when enabled (§13.6; `scan.run` always requires approval, 08 Q12). Blackout is the human's tool. **`safety.config` can never be granted to clients of kind `Agent` or `CoPilot`**, not even via `agent.allow` (SC-08-1): agents cannot change the strobe limiter, `SafetyCaps`, power limits or output ceilings, and a `lux_apply` batch containing such a command is rejected with `Forbidden { permission: "safety.config" }`.

Tool results: `structuredContent` with the JSON result plus a short `text` content summary (MCP 2025-06-18 structured output; VERIFY field name `structuredContent`). Errors use `isError: true` tool results for domain failures (validation, conflict) so the model can self-correct, and JSON-RPC errors only for protocol failures.

### 13.4 Resources

| URI | Content | Subscribable |
|---|---|---|
| `lux://project/overview` | same as `lux_overview` | yes (`notifications/resources/updated` on rev change, debounced 1 s) |
| `lux://doc/{+path}` (resource template) | canonical JSON at path | yes |
| `lux://schema/commands` | full command JSON Schema | no |
| `lux://schema/commands/{kind}` | schema for one command kind | no |
| `lux://catalog/nodes` / `lux://catalog/nodes/{type}` | node descriptors | no |
| `lux://diagnostics` | current diagnostics | yes |
| `lux://telemetry/summary` | perf summary (render ms, drops, device health) | yes (≤ 1/s) |
| `lux://history` | recent undo entries with origins | yes |
| `lux://preview/stage.png` | latest preview image (blob, base64) | no |

Prompts (MCP `prompts/*`) are defined by 08 (e.g. "build an effect", "map a prop"); 01 only provides the registry hook.

### 13.5 Branches (M5)

```rust
pub struct Branch { pub id: BranchId, pub base_rev: DocRev, pub doc: Document /* O(1) fork */, pub log: Vec<CommandEnvelope>, pub owner: ClientId }
```

* `branch.create {from: "current"}` forks the Document. Commands sent with `branch: id` apply to the fork (validated identically). A **branch preview** compiles the fork into a separate `CompiledShow` that can be routed to preview streams only (never to outputs) — budget permitting (CPU backend preview at reduced size if GPU busy).
* `branch.apply`: replays `log` onto the main Document as one transaction/undo entry. If main advanced since `base_rev`, replay may fail on conflicts (deleted targets, `expect` mismatches) → returns conflicts; the agent rebases (re-creates the branch) or the user resolves.
* `branch.diff`: semantic diff (entities added/removed/changed) for the approval UI.

### 13.6 Approval flow

Policies per role/token: `approval: never | destructive | always`. Destructive = commands that delete entities, change output/controller configuration, or LiveOps that affect outputs when `show_lock` is on.

```text
agent → lux_apply(cmds) ──► Control: policy says approval needed
Control → eligible human clients: approval.request { request_id, client: agent, label, summary, diff, expires_in: 120 }
                          (agent's MCP call stays pending; SSE keeps it alive; Control does NOT block — request parked)
human → approval.respond { request_id, approve } ──► Control applies (or rejects) → tool result returned
timeout → tool result isError: "approval timed out"
```

If no human client capable of approving is connected, the request fails immediately with `ApprovalUnavailable` (never auto-approve).

### 13.7 Rate limits and budgets for agents

Defaults per agent session: 20 `lux_apply` per 10 s; max 2 000 commands per call; max 50 000 commands per hour; `lux_preview` ≤ 2/s. Exceeded → `RateLimited` tool error with `retry_after_ms`.

---

## 14. Multi-client concurrency and conflict policy

### 14.1 Ordering

All mutations (commands and live ops from any source except the IO fast path) are serialized by the Control thread into a **single total order**. `DocRev` is the global sequence number for document changes. Every client sees patches in the same order. There is no CRDT and no merging: the engine is the authority.

### 14.2 Conflict policy

| Edit kind | Policy |
|---|---|
| Property writes (`Set`) | **Last writer wins** at property granularity. Optional `expect` (compare-and-set) per `SetProperty`: mismatch → `Conflict{path, actual}`. |
| Structural (add/remove/connect) | Applied in order; a command referencing an entity deleted by an earlier command fails L2 validation → the *whole batch* fails → client gets `ValidationFailed` and its UI re-syncs from patches. |
| `base_rev` precondition | If set and `doc.rev != base_rev`, check whether any entry since `base_rev` touched an entity the envelope touches (`touched` sets): if overlap → `Conflict{since: [entries]}`; if disjoint → apply (optimistic concurrency with entity granularity). Agents use this by default. |
| Live values (no gesture) | Last writer wins per slot (each value event replaces). |
| Gestures on the same param | **Latest gesture takes over**: `gesture.begin` by client B on a path owned by A's open gesture → B owns it; A gets `gesture.preempted`; A's subsequent `live.set` on that path are ignored until A begins a new gesture; A's `gesture.end{commit}` commits nothing for that path. |
| Simultaneous undo | Global undo is serialized; two clients pressing undo undo two entries. Studio shows the label + origin of what will be undone (`history.changed.top_origin`) to make this visible. |
| Project open/close/new | Requires `project.*`; all clients receive `doc.reset`. If another client has an open txn or gesture, the operation proceeds after auto-committing them. |

### 14.3 Presence

Clients publish `presence.set { selection, view, cursor }`. The engine rebroadcasts to others (`presence` topic) and includes open gestures. Purely advisory: no locks are taken by selection. Studio shows avatars on selected nodes/props.

### 14.4 Show lock

`sys.config.set show_lock = true` (admin or operator-with-lock-permission): while locked, document commands are rejected for all roles except `admin` (`ShowLocked` error), agents are limited to read + approved live ops, and Studio clients switch to show mode. Live ops (launch, faders, blackout) still work for operators. The lock state persists in runtime state (§16.7) so a rebooted install stays locked.

### 14.5 Fairness

Control processes the request queue in arrival order, but with a per-client token bucket (`cmd_per_s`, `live_per_s`, burst ×2). A client exceeding its bucket gets `RateLimited` for commands; excess live ops are coalesced per slot (only latest kept) rather than rejected. The Control loop time-slices: at most `control_slice_ms` (default 4 ms) of request processing before servicing compile results, readback fanout and patch emission, so one client flooding commands cannot starve patch delivery to others.

---

## 15. Security model and auth

### 15.1 Threat model

| Threat | Vector | Mitigation |
|---|---|---|
| Malicious website attacking a local engine | Browser JS → `ws://127.0.0.1:7700`, `fetch` to REST (CSRF), DNS rebinding | Token required even on loopback (runtime file, §2.3); `Origin` allowlist on WS/MCP upgrade (`tauri://localhost`, `http://localhost:*` of the bundled web UI, configured remote origins); `Host` header allowlist (rejects rebinding hostnames); Bearer-only REST (no cookies); CORS denies by default |
| LAN attacker | Connect to `0.0.0.0:7700` | Non-loopback bind **requires** auth configured (startup refuses `--serve 0.0.0.0` without `auth.mode != none` unless `--insecure-lan` is given, which logs a loud warning and limits to `viewer`+`operator`); pairing flow; per-IP brute-force lockout |
| Eavesdropping on LAN | Plain ws | Optional TLS (`tls.cert/key` or `tls.self_signed = true` with fingerprint shown for pinning in Studio); tokens never in URLs |
| Malicious project file | zip slip, path traversal in asset refs, huge JSON, billion-laughs-style nesting, malicious WGSL/WASM | 06 loader: path canonicalization confined to project dir; size/depth limits (JSON depth ≤ 128, file ≤ 256 MiB); user code sandboxed (§20); assets are content-addressed and never executed |
| Prompt injection via project content (names, notes) into AI agents | Agent reads doc text and is steered | Agents get role `agent`: no outputs/project/config tools by default; approval for destructive ops; all agent edits undoable as a unit; 08 covers content handling |
| Spoofed OSC / Art-Net / sACN input | UDP packets from LAN | OSC bound to loopback by default; `osc.allow_from: [CIDR]`; per-mapping source filter; `osc.allow_panic=false` default; DMX input merge policies (05) |
| Output flooding (engine used to flood a network) | Misconfigured or malicious output config | per-device max packet rate and global send budget (04); unicast-only option; multicast TTL default 1 |
| Resource exhaustion via API | huge batches, many subscriptions, many streams | limits (§10.2 `limits`), rate limits, per-client queue caps, max clients (default 32) |
| Local privilege | runtime file readable by other users | `0600` / user-only ACL; token rotated per engine start |

### 15.2 Roles and permissions

| Permission | admin | editor | operator | viewer | agent (default) | copilot (in-process, 08) |
|---|---|---|---|---|---|---|
| read (doc, status, streams) | ✓ | ✓ | ✓ | ✓ | ✓ | ✓ |
| doc.edit (commands, undo) | ✓ | ✓ | – | – | ✓ (approval for destructive) | – |
| live.set / live.trigger | ✓ | ✓ | ✓ | – | ✓ (configurable) | guarded (`AgentLiveGuard`) |
| live.transport / live.launch | ✓ | ✓ | ✓ | – | ✓ | live.launch only |
| live.output (arm/disarm/dim/freeze/panic, identify, test patterns) | ✓ | ✓ | ✓ | – | – | – |
| output.blackout | ✓ | ✓ | ✓ | – (`viewer_can_blackout` option) | – | – |
| **safety.config** (strobe limiter mode, `SafetyCaps`, power-limit config, output colour/brightness ceilings; SC-08-1) | ✓ | ✓ | – | – | **never grantable** | **never grantable** |
| **scan.run** (exclusive output takeover for camera mapping; SC-08-1/SC-08-5) | ✓ | ✓ | – | – | – (only via `agent.allow`, always approval) | – |
| project.open/save/new | ✓ | ✓ (save only by default) | – | – | – | – |
| sys.config / shutdown / tokens | ✓ | – | – | – | – | – |
| show_lock toggle | ✓ | – | ✓ (if `operator_can_lock`) | – | – | – |

Permissions are strings (`doc.edit`, `live.output`, `safety.config`, `scan.run`, …); roles are named permission sets in config, so custom roles are possible — except that `safety.config` is stripped from any role assigned to a token or client of kind `Agent`/`CoPilot` at authorization time. Command-level authorization maps each `Command` variant to a permission (e.g. `Stage(PatchPort)` → `doc.edit` + `outputs.config` sub-permission; any `Set`/command touching 05 `SafetySettings`, 04 `SafetyCaps`/`PowerModel`/`Psu` limits or output ceilings → `doc.edit` + `safety.config`; `Cue(..)` → `doc.edit`). `doc.edit` alone is never sufficient to weaken safety (ERRATA E22).

### 15.3 Tokens and pairing

```rust
pub struct TokenRecord {
    pub id: TokenId,
    pub name: String,                 // "iPad FOH", "Claude agent"
    pub role: RoleName,
    pub hash: [u8; 32],               // SHA-256(salt || token); token is 32 random bytes, base64url
    pub salt: [u8; 16],
    pub created: SystemTime,
    pub last_used: Option<SystemTime>,
    pub expires: Option<SystemTime>,
    pub allow_ips: Vec<IpNet>,
    pub agent_policy: Option<AgentPolicy>, // allow lists, approval level, rate limits
}
```

* Stored in `<config_dir>/tokens.toml` (user-only permissions), never in the project (projects are shared files).
* **Pairing:** an admin client calls `auth.pairing.start {role, name, ttl_s: 120}` → engine generates a 6-digit code (also printable by `lux-engine pair --role operator` on a headless box's console). A new device calls `POST /api/v1/pair {code, device_name}` → receives a token once. Codes are single-use, 5 attempts max per code, 10 failed attempts per IP per 10 min → lockout 10 min.
* Token comparison is constant-time on the hash.
* `auth.mode = "token"` (default) | `"none"` (loopback only; refused for non-loopback binds) .

### 15.4 Secrets

The engine stores no third-party secrets in v1, except optional AI provider keys (08), which live in the OS keychain (`keyring` crate) and never appear in project files, logs or API responses.

---

## 16. Watchdog, panic/blackout, safe mode, crash recovery, autosave interplay

### 16.1 Supervisor and heartbeats

Every long-lived thread updates its heartbeat (`last_ns`, `progress counter`) once per loop. The Supervisor wakes every 10 ms (RtHighest, cheap) and evaluates:

| Thread | Stall threshold | Action on stall | Action on recovery |
|---|---|---|---|
| Render | no tick for `max(3·P, 50 ms)` | set `render_stalled`; Output applies `stall_policy` (below); `health` → degraded | clear; log duration |
| Render | stalled > `render_restart_after` (default 2 s) | **restart Render thread** (§16.4) | — |
| Output | no loop > 100 ms | log + `health` critical; nothing else can send packets — if > 5 s, restart Output thread (sockets recreated) | — |
| Audio analysis | > 500 ms | AudioFeatures marked stale (Render uses decayed values → 0) | — |
| Control | no loop > 2 s | API returns `Busy` for new requests (with `retry_after`), RT unaffected; log stack sample if available | — |
| Compiler | job > `compile_cancel_ms` | cooperative cancel | — |
| API runtime | event-loop lag > 1 s (tokio task probe) | `health` warning | — |
| Supervisor itself | — | systemd `WatchdogSec` / Studio sidecar monitor restart the process if the Supervisor stops pinging | — |

**Render stall policy** (`watchdog.render_stall`): `hold` (default; Output keeps resending the last good frame), `fade_to_black { after_ms: 3000, fade_ms: 1000 }` (Output scales the held frame using the master dim override), `blackout`. The policy is executed by **Output** using only data it already has, so it works when Render is dead.

### 16.2 Output overrides (blackout, freeze, dim)

```rust
pub struct OutputOverrides {             // in a cache-line-aligned static, shared via Arc
    pub armed: AtomicBool,
    pub blackout: AtomicBool,
    pub freeze: AtomicBool,
    pub master_dim: AtomicU32,           // f32 bits, 0..1; multiplies encoded values at pack time (approximate; exact dimming is in the colour pipeline)
    pub stall_dim: AtomicU32,            // f32 bits written by Output's own stall fader
    pub generation: AtomicU64,           // bumped on any change (for status)
}
```

* **Blackout** sends all-zero channel data (respecting per-device "black" templates: e.g. DMX fixtures whose dimmer is inverted, defined in 04) — not "stop sending", because many receivers hold the last frame on signal loss. Toggling blackout is instantaneous (next device send ≤ 1 device period). It is **latched** (stays on until explicitly released) and **persisted** in runtime state.
* Writers: Control (API/Studio), IO fast path (a MIDI note mapped to blackout sets the atomic directly), Supervisor (policy), signal handler (`SIGUSR1` = blackout toggle on Unix, documented for installs; handler only stores an atomic).
* **Disarmed** = send nothing at all (used at boot for desktop, while patching).
* Master dim through overrides is an *emergency* scale on encoded bytes (non-linear w.r.t. gamma; acceptable for emergencies). The normal grand master is `/master/intensity` (05), applied linearly in the mixer; 05's strobe limiter also acts on the master Frame before the colour pipeline. 04's colour stage 1 applies only `output · port · prop_brightness` plus per-output power limiting — there is no `/master/brightness` and no limiter-multiplier slot (SC-05-9, ERRATA E8).

### 16.3 Panic

`panic` (API, OSC, MIDI mapping, Studio big red button) = in order, all within one Render tick:
1. `blackout = true` (atomic, immediate).
2. Render: stop all clips (no fade), clear launch queue, reset modulator phases and envelopes, release all live overrides, zero feedback-state textures (they may contain strobe content), clear pending triggers, clear any scan/test-pattern override (§5.4.1). 05 and 06 add their own panic duties (05 §16.2: auto-pilot off, cue lists halted; 06: recording stops and the take is committed).
3. Control: abort open transactions (commit, not revert — see §6.3), end all gestures (`commit:false`), suspend agent write access (`agents_suspended = true` until an admin re-enables), reject pending approvals, end scan mode, invoke 08's panic hook (cancel AI jobs, set co-pilot Off).
4. Emit `engine.status` + log entry with origin.

Panic does not change the Document. Releasing blackout after panic shows the idle state (empty mixer output unless clips are launched).

### 16.4 Thread restart (Render)

Rust panics on the Render thread outside node `catch_unwind` scopes (e.g. in the mixer or swap code) unwind to the thread's top-level `catch_unwind`:

```text
render_thread_main():
    loop:
        result = catch_unwind(|| render_loop(&mut ctx))
        match result:
            Ok(()) => break                              // clean shutdown
            Err(payload) =>
                log_fatal(payload, frame=k)              // via log_ring; payload string copied into fixed buffer
                restarts.push(now)
                if restarts in last 60 s >= 3: request_safe_mode_restart(); park thread; return
                ctx.reset_state_from(current_show)       // fresh StateStore (node state lost), slots from last Readback
                // live values and playing clips restored from latest Readback snapshot
                continue
```

A dedicated restart (rather than rebuilding everything) keeps the API, Output and sockets alive. Output holds the last frame meanwhile (stall policy). If the thread is *hung* (not panicked), it cannot be killed safely in-process; after `render_restart_after` the Supervisor spawns a **new** Render thread with a fresh context and marks the old thread abandoned (it may hold an `Arc` to the old show; that leak is acceptable). If a second hang happens, the Supervisor requests a process restart into safe mode.

### 16.5 Crash-loop detection and safe mode

`<state_dir>/boot.json` records the last 8 boots: `{ started, clean_exit: bool, crash_signature? }`. At boot:

```text
recent = boots where started > now - 120 s
if count(recent where !clean_exit) >= 3  → SafeMode(CrashLoop)
if --safe-mode                           → SafeMode(Requested)
if GPU init failed / panicked last boot during GPU init (signature) → backend = Cpu (not full safe mode)
```

**Safe mode** behaviour:

| Aspect | Safe mode |
|---|---|
| Render backend | CPU (GPU not initialized) |
| User code | WGSL custom nodes, WASM nodes, ISF/Shadertoy imports **disabled** (render black, diagnostic `DisabledInSafeMode`) |
| Video inputs, NDI/Spout/Syphon, media decoders | disabled |
| Outputs | **disarmed** (operator must arm explicitly) |
| MIDI/OSC/DMX input | disabled (API only) |
| AI / MCP | MCP read-only; AI sub-pool disabled; scan mode refused |
| Project | loads the requested project normally *or* offers the last autosave; `project.recover` lists options |
| UI | Studio shows a safe-mode banner with the reason and the last crash signature |
| Exit | `sys.restart {safe_mode: false}` |

Installs can set `safe_mode.arm_outputs = true` to keep the show visible even in safe mode (CPU render permitting).

### 16.6 Autosave, journal and crash recovery

The file format of snapshots and the project is owned by 06; the runtime interplay is owned here.

* **Journal:** every applied `CommandEnvelope` (including undo/redo as their resulting commands) is appended to `.autosave/journal-<snapshot_rev>.ndjson` as `{rev, at, origin, commands}` by a Worker (Control hands off a serialized line via channel; Control never does file I/O; RT-06-6). `fsync` policy: every 1 s if dirty (`autosave.journal_fsync_ms`).
* **Snapshot:** every `autosave.interval_s` (default 60 s) if the Document changed, and on significant events (project open, before `project.close`, before panic is *not* needed), Control takes an O(1) clone and a Worker serializes it to `.autosave/snap-<rev>/` (06 format), then starts a new journal file. Keep last `autosave.keep` (default 10) snapshots.
* **Clean shutdown marker:** `.autosave/clean` written last on shutdown; removed at project open.
* **Recovery on open:** if no clean marker and the newest `snap-*` + journal is newer than the saved project → `recovery_available`. Desktop: Studio asks. Headless: `recovery.auto = true` (default for `--serve`) recovers silently and logs. Recovery = load snapshot, replay journal lines in order (each validated; first invalid line stops replay with a warning), set `doc.rev`. The undo log is rebuilt from the journal tail (last `autosave.undo_restore` entries, default 200; older history is lost) (Open question Q6).
* **Disk full / I/O error:** autosave failure → `health` warning + Studio banner; engine keeps running; retries with backoff; never blocks Control.

### 16.7 Runtime state persistence (installs)

`.autosave/runtime.json` written every 1 s when changed (by a Worker, from the readback snapshot):

```rust
pub struct RuntimeStateFile {
    pub schema: &'static str,          // "luxgraph/runtime-state@1.0.0"
    pub doc_rev: DocRev,
    pub saved_at: SystemTime,
    pub transport: TransportPersist,   // playing, position (beats), bpm — shape owned by 06 (transport owner)
    pub playing: Vec<(TrackId, ClipId, f64 /*clip phase beats*/)>,
    pub live_overrides: Vec<(ParamPath, Value)>,
    pub crossfader: f32,
    pub outputs_armed: bool,
    pub blackout: bool,
    pub show_lock: bool,
}
```

On boot with `runtime.restore = true` (default for `--serve`), after loading the project and compiling, Control replays these as LiveOps (paths resolved against the new ParamTable; missing paths skipped). Transport resumes at the saved position + elapsed downtime if `transport.on_resume = continue`. Result: a power-cycled install comes back showing the same thing within seconds.

---

## 17. Telemetry and profiling

### 17.1 Per-frame stats (RT side, allocation-free)

```rust
#[derive(Copy, Clone)]
pub struct FrameStats {
    pub frame: FrameIndex,
    pub epoch: Epoch,
    pub wake_lateness_ns: i32,
    pub phase_ns: [u32; 8],              // swap, drain (1a+2), modulation, graphs, mixer, color, publish, other
    pub arr_ns: u32,                     // transport advance + arrangement (steps 1b–1c, 06 RT-06-7)
    pub cpu_render_ns: u32,
    pub gpu_frame_ns: u32,               // from timestamp queries of frame k-2 (0 if unsupported)
    pub events_drained: u16,
    pub events_dropped: u16,
    pub node_count: u16,
    pub nodes: [NodeTiming; 64],         // top-64 by cost this frame (selected via fixed-size partial sort); rest summed in `other_nodes_ns`
    pub other_nodes_ns: u32,
    pub flags: FrameFlags,
}
#[derive(Copy, Clone)] pub struct NodeTiming { pub instance: u32 /* idx in show.instances */, pub node: u32, pub cpu_ns: u32, pub gpu_ns: u32 }
```

* CPU timings: `Instant` at node boundaries (≈ 20–30 ns per read on x86 with TSC; VERIFY on Pi 5 — `CNTVCT_EL0` vDSO path).
* GPU timings: `wgpu::Features::TIMESTAMP_QUERY` (and `TIMESTAMP_QUERY_INSIDE_PASSES` where supported) with a query set per frame in a ring of 3; resolved via `resolve_query_set` + staging readback with 2-frame latency. Disabled when unsupported (some GL/WebGPU backends; VERIFY Pi 5 V3D Vulkan support).
* Per-node detailed timing is **on by default** at frame granularity for top-64; "full profiling" (every node, every frame) is enabled by `telemetry.profile = true` or the `sys.profile.start` method (time-boxed, default 10 s) and recorded into a preallocated ring that can be dumped as Chrome trace JSON (`GET /api/v1/profile/last.json`).

### 17.2 Aggregation

The telemetry aggregator runs on the Control thread (cheap) or a Worker: drains `stats_ring` and `output_stats_ring`, maintains HDR histograms (`hdrhistogram`, preallocated) per metric over sliding windows (1 s, 10 s, 60 s), per-node EWMA cost, and computes `TelemetrySummary` for the `telemetry` topic and `/metrics`.

### 17.3 Health model

```rust
pub enum Health { Ok, Degraded(Vec<HealthIssue>), Critical(Vec<HealthIssue>) }
pub enum HealthIssue {
    RenderOverBudget { p99_ms: f32, budget_ms: f32 },
    FramesSkipped { per_min: u32 },
    OutputLate { device: ControllerId, late_pct: f32 },
    DeviceOffline { device: ControllerId },
    NodeFault { instance: GraphInstanceId, node: NodeId, message: String },
    AudioXruns { per_min: u32 },
    GpuLost, CompileSlow { ms: u32 }, AutosaveFailing, ClockUnlocked { source: String },
    PromotionDegraded { thread: &'static str }, MemoryHigh { rss_mb: u32 },
    EventsDropped { ring: &'static str, count: u64 },
    PowerLimiting { psu: PsuId },          // 04 §6.5: sustained power limiting (warning)
}
```

*Implementation note (M3, power):* `PowerLimiting{psu}` is the first issue the engine reports. It is a warning: the API lists it in `engine.status.health_issues` and `health.issues` as `{ "kind": "power_limiting", "psu": "<id>", "since_ms": <unix ms> }` without changing `HealthStatus`; raise and clear hysteresis in 04 §6.5 notes.

### 17.4 Metrics (Prometheus names)

| Metric | Type |
|---|---|
| `lux_render_frame_seconds` (summary/histogram) | histogram |
| `lux_render_lateness_seconds` | histogram |
| `lux_render_frames_total`, `lux_render_frames_skipped_total`, `lux_render_frames_late_total` | counter |
| `lux_node_cpu_seconds{node_type}` | histogram (aggregated by type to bound cardinality) |
| `lux_output_packets_total{device}`, `lux_output_send_errors_total{device,reason}`, `lux_output_jitter_seconds{device}` | counter / histogram |
| `lux_compile_seconds{stage}` | histogram |
| `lux_commands_total{kind,origin_kind}`, `lux_command_errors_total{code}` | counter |
| `lux_api_clients{kind}`, `lux_api_outbound_queue_bytes{client}` | gauge |
| `lux_ring_dropped_total{ring}` | counter |
| `lux_alloc_rt_violations_total` (debug/rt-audit builds) | counter |
| `lux_autosave_last_success_timestamp` | gauge |
| `lux_power_estimate_amps{psu}` (04) | gauge |

### 17.5 Logging

`tracing` with two sinks: a non-RT subscriber (file, rotating, JSON lines in `<log_dir>/lux-engine.log`, 10 × 10 MiB) and the `log_ring` (C21) for RT threads, whose records use pre-registered format IDs (`rt_log!(Warn, FMT_NODE_FAULT, instance, node)`) so no formatting or allocation happens on RT threads. Optional Tracy integration behind `--features profile-tracy`.

---

## 18. Configuration and CLI

### 18.1 Precedence

CLI flags > environment (`LUX_*`, e.g. `LUX_PORT=7700`) > config file > built-in defaults. Project-level settings (render rate, colour defaults) live in the Document (`ProjectSettings`), not in engine config; engine config is per machine.

Config file: `--config <path>` or default `<config_dir>/engine.toml` (Linux `~/.config/luxgraph/`, macOS `~/Library/Application Support/LuxGraph/`, Windows `%APPDATA%\LuxGraph\`; installs: `/etc/luxgraph/engine.toml`).

### 18.2 `engine.toml` (with defaults)

```toml
[server]
bind = "127.0.0.1"          # "0.0.0.0" requires auth.mode = "token"
port = 7700
web_ui = true               # serve bundled Studio web build at /
allowed_origins = []        # extra origins for remote web UI
max_clients = 32

[auth]
mode = "token"              # "token" | "none" (loopback only)
tokens_file = ""            # default <config_dir>/tokens.toml
pairing = true

[tls]
enabled = false
cert = ""
key = ""
self_signed = false

[render]
hz = 0                      # 0 = use project setting (default 60)
backend = "auto"            # auto | gpu | cpu
gpu_adapter = ""            # substring match; "" = high-performance default
pool_threads = 0            # 0 = physical cores - 2 (min 1)
latency_frames = 1          # L in §4.3
max_late_periods = 2

[rt]
spin_us = 300
lock_memory = false         # true on installs
affinity = {}               # e.g. { output = [3], render = [2] }
promote = true

[output]
arm_on_boot = false         # true for --serve installs
on_exit = "fade"            # hold | fade | black
on_exit_fade_ms = 500

[watchdog]
render_stall = "hold"       # hold | fade_to_black | blackout
fade_after_ms = 3000
render_restart_after_ms = 2000

[osc]
enabled = true
bind = "127.0.0.1"
port = 7701
allow_from = []
allow_panic = false
feedback_hz = 30

[mcp]
enabled = true              # /mcp endpoint (loopback unless server.bind is public AND mcp.remote = true)
remote = false
approval = "destructive"    # never | destructive | always

[autosave]
interval_s = 60
keep = 10
journal_fsync_ms = 1000
undo_restore = 200

[recovery]
auto = false                # true for --serve
[runtime]
restore = false             # true for --serve

[telemetry]
profile = false
metrics_public = false

[log]
level = "info"
dir = ""
```

`sys.config.set` updates keys at runtime when marked hot-reloadable (osc.*, telemetry.*, watchdog.*, output.on_exit, autosave.*); others return `restart_required: true` and are written to the file.

### 18.3 CLI

```
lux-engine [run] [OPTIONS]                 # default subcommand
    --project <PATH>         open project (dir or .lux zip)
    --serve <ADDR:PORT>      bind address (implies install defaults: arm_on_boot, recovery.auto, runtime.restore)
    --port <N>               port only (0 = ephemeral, written to runtime file)
    --config <PATH>
    --arm / --no-arm         override output.arm_on_boot
    --safe-mode
    --backend <auto|gpu|cpu>
    --hz <N>
    --set <PATH=VALUE>       repeatable; applied at boot as ControlEvent::SetSlot via Control (M0+)
    --bpm <BPM>              initial Internal transport tempo (06 transport)
    --play                   start the transport at boot
    --headless               no display surfaces opened (still allows network outputs)
    --log-level <LEVEL>      --log-json
    --insecure-lan           allow public bind without auth (viewer+operator only)
    --force-unlock           take over a project lock
    --print-token            print the local owner token to stdout (for scripts/sidecar)
    --sidecar                desktop mode: write runtime file, detach from parent, report port on stdout as JSON
lux-engine mcp [--connect URL] [--token-file PATH] [--spawn]
lux-engine pair --role <ROLE> [--name NAME]      # prints a pairing code (talks to running engine)
lux-engine token {list|create|revoke}            # manage tokens file (offline)
lux-engine check <PROJECT>                       # load, migrate (dry), validate, compile; prints diagnostics; exit code 0/1
lux-engine render-frames <PROJECT> --frames N --hz H --out DIR [--start-beats B] [--format png|bin]  # offline, VirtualClock
lux-engine ctl <METHOD> [JSON]                    # one-shot JSON-RPC call to a running engine (e.g. `ctl output.blackout '{"on":true}'`)
lux-engine doctor                                # checks RT privileges, timer resolution, GPU adapters, NICs, firewall hints
lux-engine version
```

The virtual receiver is **not** an engine subcommand: it is the separate binary `tools/lux-recv` (owned by 04; Art-Net, sACN with multicast join, DDP via `lux-output::decode`; terminal and spatial PNG output via the stage `layout_json` export) (ERRATA E15).

Exit codes: 0 ok; 1 generic error; 2 usage; 3 bind failed; 4 project locked; 5 project load failed (`check`); 70 internal error/unclean.

`doctor` output example (part of support workflow): RT promotion results per class, measured sleep jitter (1 s sample, p50/p99), GPU adapters and features (timestamp queries), clock source, power-throttling state, open firewall ports.

---

## 19. Zero-allocation and RT-safety enforcement

### 19.1 Allocation guard

`lux-core::rt::alloc` provides a global allocator wrapper (`RtGuardAlloc<System>` or wrapping `mimalloc`):

```rust
thread_local! { static RT_SECTION: Cell<u32> = const { Cell::new(0) }; }   // nesting depth
static VIOLATIONS: AtomicU64 = AtomicU64::new(0);

unsafe impl<A: GlobalAlloc> GlobalAlloc for RtGuardAlloc<A> {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if RT_SECTION.with(|c| c.get()) > 0 { self.on_violation(l, Kind::Alloc); }
        self.inner.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if RT_SECTION.with(|c| c.get()) > 0 { self.on_violation(l, Kind::Dealloc); }
        self.inner.dealloc(p, l)
    }
    // realloc/alloc_zeroed likewise
}

pub struct RtSection; // RAII guard: increments RT_SECTION on new, decrements on drop
#[macro_export] macro_rules! rt_section { ($body:block) => {{ let _g = $crate::rt::RtSection::enter(); $body }} }
```

* `on_violation`: increments `VIOLATIONS`; in `rt-audit` builds also records a backtrace into a preallocated slot (backtrace capture itself allocates, so it first decrements the section counter, captures, then re-increments) and, if `LUX_RT_ABORT=1`, aborts.
* Release builds: guard compiled in but `on_violation` only counts (cost: one TLS read per allocation — acceptable; can be compiled out with `--no-default-features`).
* Scopes: `Render::tick` (after swap allocation-free region), `Output::run_once`, `Audio::analyze`, IO fast-path resolution, render pool job bodies.
* Escape hatch: `rt_unchecked!{}` for audited code that frees on purpose (none expected); every use requires a `// RT-AUDIT:` comment and is grep-checked in CI.

### 19.2 CI enforcement

* **Steady-state test:** for each golden project (small, medium, 100k-pixel CPU), boot engine with `VirtualClock`, run 120 warm-up frames (allocations allowed while caches/pools settle), then 1 000 frames including: param changes, clip launches, value-only edits, OSC input, one structural edit with swap, preview subscription on/off. Assert `VIOLATIONS == 0` after warm-up. **M0 variant (blocking from M0):** the demo project on the CPU backend, two tracks, `--set`-driven slot changes and transport play; the guarded scope covers render, mixer, colour and output (no OSC, preview or structural edits, which do not exist in M0).
* **Lint:** RT crates (`lux-render`, `lux-mixer`, `lux-color`, `lux-output`) `#![deny(clippy::disallowed_methods, clippy::disallowed_types)]` with `clippy.toml` listing `std::sync::Mutex`, `std::sync::RwLock`, `parking_lot::Mutex` (in RT modules, via module-level config), `std::thread::sleep` (use `rt::sleep_until`), `std::fs::*`, `std::net::TcpStream`, `Vec::push` is **not** banned (used in non-RT setup) — RT modules are separated into `rt/` submodules where `disallowed_methods` additionally include `Vec::push`, `String::push_str`, `format!` (via `clippy::disallowed_macros`), `Box::new`, `Arc::new`.
* **Dependency direction check** (spine §13): `cargo deny`/custom script ensures RT crates don't depend on tokio, `lux-api`, `lux-ai`, and enforces the stage/output edges of ERRATA E3: `lux-stage → lux-stage::output_doc` (data-only output document types; depends only on lux-core and lux-ic), `lux-output`/`lux-color → lux-stage`, never `lux-stage → lux-output`.

### 19.3 Locks

No locks on RT threads; enforced by the lint above and by a debug-build `parking_lot` shim that panics when locked inside an `RtSection`.

### 19.4 Panic strategy

`panic = "unwind"` in all profiles (required for node quarantine and Render restart). A custom panic hook formats into a preallocated 4 KiB buffer when on an RT thread and pushes a `LogRecord`; on non-RT threads it uses normal logging. Panics in `Drop` during unwinding abort the process (Rust default) → external restart + crash-loop accounting.

---

## 20. Plugin loading boundaries

| Tier | Mechanism | Runs on | Isolation | Hot-load | Milestone |
|---|---|---|---|---|---|
| Built-in nodes, encoders, importers | Rust, compiled in; registered via `inventory`-style static registries | wherever needed | none (trusted) | no | M0 |
| WGSL custom nodes / ISF / Shadertoy | Source text in project assets; naga validation + transpile on Compiler/Workers | GPU | naga validation; bounded loops not enforceable → GPU timeout/TDR risk mitigated by per-node GPU time telemetry and auto-quarantine when a node exceeds `gpu_node_budget_ms` × 3 frames; disabled in safe mode | yes (recompile → swap) | M1 (WGSL), M3 (ISF) |
| WASM CPU nodes | `wasmtime`; instance pre-created by Compiler; memory pre-grown to declared max; **fuel** per call and **epoch interruption** as backstop; no WASI by default (no FS/net); host functions only from the node SDK (02) | Render pool (CPU) | sandboxed; trap → node quarantine | yes | M2 |
| Out-of-process extensions | Any language; connect via WS/MCP with an `extension` token; contribute content through commands, or video via NDI/Spout/Syphon/WS texture streams | separate process | process boundary + auth/roles | yes | M2+ |
| Native dynamic libraries (dylib) | **Not supported** in v1 (no stable Rust ABI; would void RT and crash guarantees) | — | — | — | revisit M6 (Q4) |

WASM on RT threads: wasmtime calls must not allocate in steady state — instance memory is pre-grown, `memory.grow` beyond the declared max traps; host calls avoid allocation; fuel refuel is a field write. VERIFY wasmtime's per-call overhead and whether entering a store allocates (expected: no, with `Store` reused). 02 owns the node ABI.

---

## 21. Error model

```rust
#[derive(thiserror::Error, Serialize, JsonSchema, specta::Type)]
#[serde(tag = "code")]
pub enum LuxError {
    ParseError { message: String },                          // -32700 / HTTP 400
    InvalidRequest { message: String },                      // -32600 / 400
    MethodNotFound { method: String },                       // -32601 / 404
    InvalidParams { message: String, path: Option<String> }, // -32602 / 400
    Internal { message: String, incident: Ulid },            // -32603 / 500
    Unauthorized,                                            // -32001 / 401
    Forbidden { permission: String },                        // -32002 / 403
    NotFound { what: String, id: String },                   // -32004 / 404
    Conflict { detail: ConflictDetail },                     // -32009 / 409
    ValidationFailed { index: u32, reason: ValidationReason }, // -32010 / 422
    Busy { retry_after_ms: u32 },                            // -32011 / 503
    ShowLocked,                                              // -32012 / 423
    VersionMismatch { supported: Vec<u32> },                 // -32013 / 426 (HTTP: 400 + header)
    ProjectLocked { by_pid: u32, host: String },             // -32014 / 409
    ApprovalRequired { request: Ulid },                      // -32015 / 202 (pending)
    ApprovalDenied | ApprovalTimeout | ApprovalUnavailable,  // -32016..-32018 / 403
    LoadFailed { message: String, diagnostics: Vec<Diagnostic> }, // -32020 / 422
    RateLimited { retry_after_ms: u32 },                     // -32029 / 429
}

pub enum ValidationReason {
    DanglingRef { path: String, id: String }, DuplicateId { id: String },
    TypeMismatch { path: String, expected: String, got: String },
    OutOfRange { path: String, min: f64, max: f64, got: f64 },
    IndexOutOfBounds { list: String, index: u32, len: u32 },
    LimitExceeded { what: String, limit: u64 }, ExpectMismatch { path: String, actual: serde_json::Value },
    Unsupported { what: String }, Other { message: String },
}

pub struct Diagnostic {
    pub severity: Severity,           // Error | Warning | Info
    pub code: &'static str,           // "graph.type_mismatch", "stage.overlapping_universes", "output.unreachable"…
    pub message: String,
    pub target: Option<DocPath>,      // what to highlight in the UI
    pub related: Vec<DocPath>,
    pub epoch: Epoch,
}
```

JSON-RPC error object: `{ code: <int>, message: <human>, data: <LuxError JSON> }`. `Internal` errors log the full context with an `incident` ULID that is returned to the client for support.

---

## 22. Live-show edge cases and failure modes

| # | Scenario | Expected behaviour |
|---|---|---|
| E1 | Studio crashes / is force-quit mid-show | Engine unaffected. Open gestures end with `commit:false` after 2 s; live values in show mode persist. On relaunch Studio reattaches via runtime file and resyncs (snapshot or resume). |
| E2 | Network cable to remote UI unplugged | Same as E1 for that client; session kept 60 s for resume. |
| E3 | Two operators drag the same fader | Latest gesture takes over (§14.2); first gets `gesture.preempted`; Studio shows who holds it. |
| E4 | AI agent submits 50 000-command batch during show | Rate/size limits reject (> 2 000 per call); show lock rejects entirely; within limits, batch applies atomically within the Control time slice budget; compile happens off-thread; Render never waits. |
| E5 | Edit causes compile taking 5 s (huge stage change) | Old show keeps running; `diag` "compiling…" with progress; further edits coalesce; swap when done. |
| E6 | Compile produces errors in one graph | That node/instance renders black (or last-good per node policy, 02); everything else swaps in. |
| E7 | Node panics at runtime | Quarantined for the epoch; `NodeFault` diagnostic; recompile (any edit) un-quarantines it to retry. |
| E8 | Render overrun (GPU too slow) for sustained periods | Frames late/skipped, animation time stays on grid (no slow-motion); `RenderOverBudget` health; Studio suggests lowering rate/resolution. Optional `render.auto_degrade` (M3): reduce preview taps, then canvas resolution scale. |
| E9 | GPU device lost (driver reset, eGPU unplug) | Output holds; recompile on CPU backend if within budget else on re-created GPU device; node GPU state fresh; health Critical until recovered. |
| E10 | NIC goes down / IP changes | Output sockets return errors → device `Offline`, counters; sockets re-bound on interface change (netlink/SCNetworkReachability/NotifyIpInterfaceChange, 04); render unaffected. |
| E11 | Laptop sleeps mid-show | On resume: clock jump detection (§4.6), transport per `on_resume`, devices re-warmed. Armed outputs prevent idle sleep in the first place (§3.2). |
| E12 | Audio device unplugged | cpal error → AudioFeatures stale → decays to 0 over 500 ms; IO/Audio retries device every 2 s; reconnect restores. Beat-synced clips fall back to internal/Link clock. |
| E13 | MIDI controller unplugged/replugged | IO re-enumerates every 1 s (or on OS notification); mappings bind by port name + optional USB serial. |
| E14 | Link peer joins/leaves with different tempo | Link session tempo governs if `link.enabled`; tempo changes slewed per §4.2 C2. |
| E15 | Timecode dropout | Freewheel for `tc.freewheel_frames` (default 30 frames at TC rate), then stop or hold per setting (06). |
| E16 | Disk full during autosave | Health warning; show continues; journal writes fail → warning that crash recovery is degraded. |
| E17 | Project folder on USB stick removed | Asset reads fail for not-yet-cached media → those nodes show last frame/black; save fails with a clear error; offer save-as. |
| E18 | Engine process crash (segfault in driver) | systemd/Studio restarts it; recovery from snapshot+journal; runtime state restores playing clips/blackout/arm; crash-loop → safe mode. Devices see a gap of ≈ restart time (typ. 1–3 s) during which most receivers hold last frame. |
| E19 | Operator hits blackout while Render is hung | Works: Output reads the atomic directly. |
| E20 | sACN/Art-Net input loop (engine receives its own output) | 05/04: input sources filtered by CID/IP; loop detection warning. |
| E21 | Conflicting project open from two clients | Serialized; second gets the new project's `doc.reset`; if the second targeted a different project, it simply opens after the first completes. |
| E22 | Token compromised | `lux-engine token revoke` or `sys.tokens.revoke`; active sessions of that token are disconnected immediately. |
| E23 | Clock source jump backwards (VM migration, buggy TSC) | `MonoNs` is clamped monotonic (`max(prev, now)`); a backwards jump > 10 ms logs `ClockAnomaly`; Render treats it as zero elapsed. |
| E24 | Render rate change mid-show | Applied at a frame boundary; FrameLocked devices re-grid; no packet burst. |
| E25 | Huge preview demand from many remote clients | Preview thread shares conversions; per-connection bandwidth adaptation; Render only fills taps with subscribers; if Preview falls behind it skips frames (never back-pressures Render). |
| E26 | User deletes a track whose clip is playing | Command applies; next swap stops the clip (fade-out from its settings); undo restores the track; playback does not auto-resume (runtime state is not part of undo). |
| E27 | Schema migration needed on open of an older project | 06 migrates in memory; first save writes new version; a backup copy `project.json.bak-vN` is kept. |

---

## 23. Testing strategy

### 23.1 Unit tests

| Area | Cases |
|---|---|
| Clock/pacing | `sleep_until` never returns before deadline (VirtualClock + real clock with tolerance); grid computation: deadlines are `T0 + k·P` exactly after 10⁶ ticks (no float drift: P stored as integer ns, fractional remainder via Bresenham accumulation for rates like 60 Hz = 16 666 666.67 ns); lateness > 2P skips without burst; rate change re-grids at frame boundary. |
| ClockMap | slew bounded by `max_slew_ppm`; step only when stopped or error > threshold; never maps to decreasing mono. |
| Paths | parse/format round trip; invalid paths rejected (bad ULID, uppercase key, empty segment); name-slug collisions. |
| Commands | each handler: apply → inverse → doc equals original (structural equality); duplicate ID rejected; dangling ref rejected; clamping with warning vs strict rejection. |
| Batch atomicity | batch with failing 3rd command leaves doc and rev unchanged; no patches emitted; no journal line. |
| Undo/redo | linear undo/redo of 100 random entries returns to each intermediate state; redo cleared on new entry; `scope: mine` conflict detection when another client touched same entity; selective undo succeeds when disjoint. |
| Coalescing | 200 `Set` on same path within window → 1 entry with first-old/last-new; different paths → separate; window expiry seals; gesture end seals; interleaved other-client entry seals. |
| Gesture | begin/live/end commit produces exactly one `Set` with begin value as inverse; `commit:false` produces none and releases live; preemption; disconnect grace. |
| DirtySet propagation | table-driven: each command kind → expected recompiled parts. |
| Slot carry | live value survives recompile when ParamKey stable; lost when param removed; epoch-tagged event for old epoch remapped/discarded. |
| State carry | same StateKey moved; signature change → fresh (+`migrate_into` called on Render); removed → retired to the Graveyard grace pool; key re-referenced within 60 s → pooled object re-injected through `ShowSwap`; expired → dropped on Graveyard; CPU pixel-state gather on TopologyVersion change matches 03 remap identity. |
| Tick order | transport `Locate` event applied in the same tick (step 1a before 1b); launch scheduling sees that tick's beat. |
| Channels | `size_of::<ControlEvent>() <= 48`; each channel constructor is called by exactly one producer thread (debug assertion on producer thread id). |
| Overrides | blackout atomic respected by Output pack step (with fake encoder); freeze holds previous frame. |
| Auth | role/permission matrix table test: every method × role → allowed/forbidden; constant-time compare; pairing code attempt limits and expiry. |
| OSC | pattern matching (`*`, `?`, `[!a-z]`, `{a,b}`) vs trie; alias generation incl. collision suppression; `/norm` curve mapping; query reply address; bundle timetag scheduling order. |
| JSON-RPC | parse errors, batch requests, notifications without id, unknown method, oversized message. |

### 23.2 Golden / snapshot tests (`insta`)

* **Protocol schema:** generated TS (`proto.ts`) and JSON Schema snapshots; any change requires an explicit snapshot update and a protocol minor/major bump check (CI script compares `protocol_version` constant vs schema diff classification: additive → minor).
* **Canonical JSON** of commands (one fixture per command variant) — guards the journal format.
* **Patch streams:** fixture scenario (create track, add clip, set param, delete clip, undo) → exact `doc.patch` sequence.
* **OSC tree:** `GET /api/v1/osc/tree` for a fixture project.
* **MCP:** `tools/list` and `resources/list` outputs; tool input schemas.
* **Binary stream headers:** byte-exact fixture for each stream kind.
* **Offline render:** `lux-engine render-frames` of fixture projects → PNG/bin goldens (with tolerance for GPU; exact for CPU backend).

### 23.3 Property tests (`proptest`)

| Property | Generator |
|---|---|
| P-UNDO: `apply(cmds); undo×n` ⇒ original doc; `redo×n` ⇒ final doc | random valid command sequences from a model-based generator that tracks existing IDs |
| P-PATCH (Invariant P1): client replaying patches from snapshot@r0 equals snapshot@rN, with and without server-side coalescing, with filtered subscriptions per-prefix equality | random command sequences + random client join points |
| P-SERDE (D5): Document serialize/deserialize round trip | arbitrary documents |
| P-COMPILE-DET: compile(doc) twice ⇒ structurally identical CompiledShow (excluding GPU handles); incremental compile ≡ full compile | random docs + random edit sequences |
| P-CARRY: for edits not touching node X, StateKey(X) unchanged | random graph edits |
| P-JOURNAL: snapshot@r + replay(journal) ≡ doc@rN | random sequences + random crash points (truncate journal at random byte → replay stops at last complete line) |
| P-TXN-ABORT: abort with no interleaving restores exact pre-txn doc; with interleaving, inverse application leaves interleaved changes intact | two-client interleavings |
| P-CONFLICT: `base_rev` check never accepts an envelope touching an entity modified since base_rev | random multi-client histories |

### 23.4 Integration tests (headless engine in-process and as a subprocess)

1. **Boot & stream (M0):** start `lux-engine run --project fixtures/line_matrix --arm --bpm 120 --play` with `tools/lux-recv`; assert the receiver gets the golden two-track frame for a known generator at frame N (CPU backend). From M1 the same test also runs with `--port 0`.
2. **Edit latency:** WS client sets a param default; measure from `cmd.apply` response to first receiver packet reflecting it ≤ 2 periods + output offset. Structural edit (add node) ≤ compile time + 2 periods; zero skipped frames during the edit.
3. **Multi-client:** 3 WS clients + 1 MCP session concurrently; random edits; all clients converge to the same doc snapshot; no lagging resets under nominal load.
4. **Reconnect/resume:** kill client socket, edit from another client, resume with `last_rev` → replayed patches; beyond ring → `resync_required`.
5. **Backpressure:** a client that never reads → marked lagging, others unaffected, Control loop latency unaffected (< 5 ms p99).
6. **REST parity:** each REST endpoint produces the same effect and patches as the WS method.
7. **OSC:** TouchOSC-like script sends `/lux/track/1/opacity/norm` ramps; readback reflects within 1 frame; feedback subscription receives values at ≤ 30 Hz.
8. **MCP conformance:** run an MCP client (official SDK test client — VERIFY availability of an MCP conformance suite) through `initialize`, `tools/list`, `tools/call lux_apply`, resource subscribe/update; stdio bridge equivalence.
9. **Approval flow:** agent destructive apply → `approval.request` to Studio test client → approve/deny/timeout paths.
10. **Autosave & recovery:** run edits, `kill -9` the engine at random times (20 iterations), restart → recovered doc equals last journaled rev; runtime state restored (playing clip, blackout).
11. **Crash loop:** inject panic at boot 3× via `LUX_TEST_PANIC_AT=boot` → 4th boot in safe mode with outputs disarmed and WGSL disabled.
12. **Render restart:** inject panic in mixer (`LUX_TEST_PANIC_AT=mixer:frame=500`) → Output holds last frame (receiver sees identical frames), Render restarts within 1 frame + restart time, live values preserved.
13. **Render hang:** inject infinite loop → Supervisor spawns new Render after 2 s; stall policy observed at receiver (hold / fade / blackout variants).
14. **Blackout while hung:** with Render hung, `output.blackout` → receiver sees zeros within one device period.
15. **Project switch with crossfade:** receiver frames show a monotonic blend over the configured duration.
16. **Security:** WS upgrade with foreign `Origin` rejected; missing token rejected; `--serve 0.0.0.0` without auth refuses to start; DNS-rebinding `Host` rejected; viewer role cannot `cmd.apply`.

### 23.5 Performance tests (CI on dedicated runners, nightly)

* Allocation guard test (§19.2) — **blocking** in every CI run.
* Pacing jitter: Output packet timestamps captured by the virtual receiver with `SO_TIMESTAMPNS` (Linux) over 60 s; assert p99 |jitter| < 1 ms on the Linux perf runner (with RT privileges) and report (non-blocking) on macOS/Windows runners.
* Render budget regressions: per fixture, p99 render time tracked over commits (fail on > 15 % regression).
* Control throughput: 10 000 `Set` commands/s sustained with 5 subscribed clients; patch delivery p99 < 20 ms locally.
* Compile latency: value-only edit visible ≤ 1 frame; single-graph structural edit in a 50-graph project compiles < 20 ms (CPU backend) — targets, tracked.

### 23.6 Chaos & soak

* 24 h soak on a Pi 5 and a desktop: random edits every 2 s by a scripted agent, random clip launches, preview clients connecting/disconnecting; assert no memory growth (> 5 % RSS after first hour), no skipped-frame trend, no ring drops.
* Network chaos (tc netem on Linux): latency, loss, and bandwidth caps on the WS link → stream adaptation works, no Control impact.
* Fault injection hooks (`lux-core::faults`, compiled only with `--features fault-injection`): panic/hang at named sites, slow compile, disk full, GPU device lost simulation (wgpu `Device::destroy`), audio device removal, NIC down (bind to a dummy interface and remove it).

### 23.7 Fuzzing (`cargo-fuzz`)

Targets: JSON-RPC envelope decode; `Command` decode + apply on a fixture doc (must not panic: errors only); OSC packet decode + address resolution; binary upload chunk handling; project loader (with 06); `DocPath` parser.

---

## 24. Milestone breakdown

### M0 — First light (minimal, concrete)

This section matches the **unified M0 scope** of ERRATA-review-1 exactly; anything not listed is in a later milestone. M0 crates: lux-core, lux-model, lux-stage, lux-graph, lux-render (CPU only), lux-mixer, lux-show (transport only), lux-ic, lux-color, lux-output, lux-engine, and tools/lux-recv. **Not in M0:** lux-api, lux-io, lux-ai, apps/studio. Workspace and CI run on Linux, macOS and Windows.

| Item | Scope in M0 (01's part) | Explicitly NOT in M0 (milestone) |
|---|---|---|
| lux-core | `Id<T>`/`IdGen`; `MonoNs`/`FrameIndex`/`Beats`; `SystemClock` and `VirtualClock`; hybrid `sleep_until`; `ThreadClass` with Linux `SCHED_FIFO` promotion and nice fallback (no-op plus warning on macOS/Windows); `rt_log!`; `FixedRing`; allocation-guard global allocator (`RtGuardAlloc`); `SourceTag` | macOS time-constraint, MMCSS, power-throttling APIs, rtkit (M1); `ClockMap`, clock domains, resume detection (M2–M4) |
| Threads | **Control** (load plus one synchronous full compile), **Render**, **rayon render pool**, **Output**, **Supervisor** (heartbeat logging only). Retired shows are dropped on Control after epoch ack. | Compiler, Graveyard (M1); IO, API, Preview (M1–M2); Audio, Link (M2); Serial writers (M3); Audio-out (M4) |
| Loader | Read-only directory project subset (06's loader): `project.json`, `stage/stage.json`, `stage/props.json`, `stage/controllers.json`, `content/graphs/*.json`, `performance/mixer.json`, deserialized **directly** into the `imbl` Document, with a `SchemaTag` major-version check | Commands, undo, save, migrations framework, assets (M1) |
| Document | `lux-model` with `imbl`; entities needed for M0: Line/Matrix props, controllers/ports (embedding 04 output doc types), 2 content tracks each with one fixed graph from `mixer.json`, master | — |
| Commands | **None.** No `Command` enum handlers, no `CommandEnvelope`, no undo log, no journal | Everything in §6 (M1) |
| Stage / graph / mixer content | Per 03/02/05 M0 (Line+Matrix PixelTable and PatchTable; about 15 CPU nodes with hand-written graph JSON; two-track MixerProgram with 5 blend modes and linear master intensity) | Canvases, buffer sets, remap, kNN; GPU backend (M1+) |
| Transport | 06 `lux-show::transport` (single owner): Internal source, constant BPM, Play/Stop via CLI flags (`--bpm`, `--play`); `TransportSnapshot` feeds `TimeInfo` (beat, bpm, beat_phase). Steps 1a/1b of §8.1 only. | Link, MIDI clock, timecode, tap/nudge, arrangement (step 1c) (M2–M4) |
| Compile & swap | Full, non-incremental compile to `CompiledShow` (`CompiledStage` with PixelTable + PatchTable, 2 graph programs, mixer program, output plan), published through `ArcSwap` plus swap ring plus epoch ack; `StateStore` initial install via `ShowSwap` | Incremental compile, Compiler thread, carry-over across recompiles, grace pool, value-only fast path (M1) |
| ControlState | Slots plus `ControlEvent::SetSlot` ring (C3) from Control; CLI `--set path=value` is resolved by Control and sent as `ControlEvent::SetSlot { source: SourceTag::Script }` | Readback snapshot, live ops API (M1) |
| Colour | Per 04 M0: CPU pass into `FrameOut.encoded` (step 7) | GPU colour path and its readback (M3) |
| Output contract | `FrameOut` triple buffer (C7); Output thread with 04's TimerQueue, `FreeRun` and `FrameLocked{fixed offset}`, Burst pacing; overrides atomics (armed, blackout); Linux `sendmmsg` with `send_to` fallback; `OutputCmd::InstallPlan` + `output_epoch_ack` for the initial plan | Adaptive offset, TcGen jobs, serial writers, input merge (M1–M4) |
| Safety | SIGINT/SIGTERM graceful shutdown (black plus sACN stream-terminated ×3); SIGUSR1 blackout toggle; per-node `catch_unwind` on the CPU backend with Black policy | Watchdog restart, safe mode, crash recovery, runtime state (M1) |
| API | **None** (no WS/REST/OSC/MCP; SC-10) | everything in §10–§13 (M1–M2) |
| Telemetry | `FrameStats` ring (C10) and output counters (C11) → Control → log summary every 5 s (render ms p50/p99, late/skipped frames, packets sent) | per-node timing UI, Prometheus (M2) |
| CLI | `lux-engine run --project P [--hz N] [--arm] [--set path=value]… [--bpm B] [--play]`; `lux-engine render-frames` (offline, `VirtualClock`) | `mcp`, `pair`, `token`, `ctl`, `doctor`, `check` (M1–M2). The receiver is `tools/lux-recv`, not an engine subcommand |
| RT enforcement & tests | Alloc guard and the blocking steady-state zero-allocation CI test covering render, mixer, colour and output (§19.2 M0 variant); two-track golden frame end-to-end through `tools/lux-recv`; node panic fault injection; demo project load | clippy disallowed-method lints (M1) |

M0 exit (as spine §14): the engine streams a pattern from the demo project to real hardware and to `tools/lux-recv`, with the allocation test green and pacing jitter measured.

### M1 — Studio

* `lux-api` arrives. WebSocket protocol v1: handshake, auth (local owner token, Origin/Host checks), `cmd.apply`/`validate`, `doc.snapshot`/`get`/`query`, `doc.patch` subscription (with `PatchOrigin.seq`), `undo`/`redo`/`history`, gestures, `live.set`/`release`, `stream.open` for `pixels` (incl. `force_keyframe`) and `node_tap` (incl. `GraphOwner::Preview` instances), `engine.status`, `diag`, `sys.status`, `project.*`, asset upload, `stage.layout` and the `LXPG` pixel-geometry endpoint, `telemetry.layout`, `graph.types`.
* specta TS generation (+ `compat.ts`, `curves.ts`) + schema CI check; JSON Schema endpoint.
* `Command` framework and handlers, undo log with coalescing, transactions; project save, migrations framework and assets (06).
* Compiler thread, incremental compile, dirty propagation (incl. `StageDirtyDetail`), value-only fast path, state + slot carry-over, Graveyard with state grace pool, swap-time pixel-state gather.
* Readback snapshot; `ctl.slots`, values stream.
* Autosave + journal + recovery; clean marker; project lock; runtime discovery file + `--sidecar`.
* Supervisor with stall detection, Render restart, stall policy; crash-loop safe mode.
* macOS time-constraint + App Nap; Windows MMCSS + high-res timers + EcoQoS opt-out; Linux rtkit.
* REST: health, status, commands, params, output blackout/arm, metrics (basic).
* `check`, `ctl`, `doctor`, `token` subcommands. Clippy RT lints.
* Output: incremental per-device plan compile and package hot-swap (`output_retired_ring`).

### M2 — Live

* IO thread: OSC tree (canonical/name/index aliases, query, feedback, bundles), IO fast path into Render, MIDI/HID input, `input.key`, `mapping.learn.*`, `mapping.devices`, `mapping.takeover`.
* MCP server: Streamable HTTP + stdio bridge, tools/resources (§13.3–13.4), agent role, rate limits, approval flow, `undo scope: mine`; `safety.config` permission enforcement.
* Multi-client: presence, roles editor/operator/viewer, pairing for remote devices, TLS optional, show mode & capture, show lock, `ClientKind::StudioShow` operator builds (SC-07-3).
* Audio capture + analysis threads and features ring; Link thread (`link_state`, `link_cmd_rt`/`link_cmd_ctl`); full transport inputs (tap, nudge, Link; 05 semantics on 06's `TransportState`); `transport_clock`; `live.state` session grid notifications (with `at_ns`); `clip/scene/transport`, `cue.*`, `perf.flash`, `autopilot.set` methods; Art-Net/sACN input into `input_universes`.
* Telemetry: per-node CPU/GPU timings in Studio, Prometheus full set, profile capture.
* Preview thread with bandwidth adaptation, `meters` and `audio` streams.

### M3 — Stage

* Device events and health in protocol (`devices` topic), surface previews (JPEG/WebP; h264 codec 4 with `video.h264`), GPU colour path with epoch-tagged readbacks and `output_light` tap, GPU device-lost recovery and CPU fallback, NIC change handling, `render.auto_degrade`, OSC over TCP/SLIP (if demanded), sleep/resume handling.
* Serial writer threads (`serial_slots`); FSEQ reader channels `seq_frames`/`seq_req` (SC-06-10); `output.identify` targets and `output.test_pattern` (07 R10).

### M4 — Arrangement

* Timecode clock domain (`tc_io` on IO, `tc_ltc` on Audio analysis; ClockMap/PLL; Render-side chase), MIDI clock (`midi_clock`), Audio-out callback (`audio_clock`, `audio_pcm`, `audio_seek`), arrangement process at step 1c, `capture_ring` recording, Output `TcGen` jobs (Art-Net timecode, FPP multisync), `arrangement.audio.peaks`.
* Runtime-state persistence complete for installs, show lock hardened (operator-only installs), `on_resume` policies, `--serve` install defaults polished, systemd packaging.

### M5 — AI

* Branches (`branch.*`), branch preview compilation, semantic diff for approvals, MCP resource subscriptions for diagnostics/history, agent policy profiles.
* `ClientKind::CoPilot` in-process client with `AgentLiveGuard`, bounded AI Workers sub-pool + governor (SC-08-2), scan mode (`scan.*`, `scan.run`; Render-generated patterns, 04 `ScanMode`).

### M6 — Scale

* Cluster clock (PTP/NTP ClockMap), multi-engine control (engine-to-engine protocol reusing JSON-RPC, owned by a future spec), optional per-NIC Output threads, revisit native plugins (Q4), OAuth for remote MCP (Q11).

---

## 25. Interfaces with other subsystems

### 25.1 What 01 provides

| Provided item | Crate | Consumers |
|---|---|---|
| `Id<T>`, typed id aliases, `IdGen` (monotonic ULID) | lux-core | all |
| `MonoNs`, `DeltaNs`, `FrameIndex`, `Beats`, `Clock`, `SystemClock`, `VirtualClock`, `ClockMap`, `sleep_until` | lux-core | 04 (output pacing), 05 (Link, MIDI clock, audio), 06 (transport, timecode, audio-out) |
| `ThreadClass`, `promote_current_thread`, `RtSection`/`rt_section!`, `RtGuardAlloc`, `rt_log!`, `FixedRing` | lux-core | 02, 04, 05, 06 (RT code) |
| `SourceTag` (§5.3), `ClientKind` and `Origin` (§6.5) — single definitions (ERRATA E11) | lux-core::rt / lux-model | 05, 06, 07, 08 (reference only; never re-declared) |
| Engine services (ERRATA E21): `WorkerPool`/`JobHandle` (Workers incl. the bounded AI sub-pool), `EngineCaps` (backend, GPU features, CPU counts, pixel budgets), `GpuContext` (`wgpu::Device`/`Queue` handles shared by Render and Compiler), `DeviceLostEvent` (§8.4), `PreviewChannel` (preview taps, §10.8), `ApplyCx` (command handler context; 02's former `CommandCtx`) | lux-engine / lux-render / lux-model | 02, 03, 04, 08 |
| `Document`, `IdMap`, `DocPath`, `ParamPath`, `ParamMeta`, `Value`, `ParamRegistry` | lux-model | 02, 03, 05, 06, 07, 08 |
| `Command` (framework + `Set`/`ListOp`), `CommandHandler`, `ApplyCx`, `Applied`, `Change`, `CommandEnvelope`, `ApplyResult`, `UndoLog`, `UndoEntry`, `CoalesceKey`, `GroupRef` | lux-model | 02/03/05/06 implement handlers for their variants; 07/08 build envelopes |
| `LiveOp` (framework variants), `ControlEvent`, `SlotId`, `SlotState` (incl. 06's arrangement fields), `RtState`, `Readback` — `RtState.slots` is the single live-parameter store (ERRATA E6) | lux-model / lux-core | 02 (ParamLayout holds `SlotId`s), 05 (session ops & state, modulation), 06 (transport state, arrangement layer), 07, 08 |
| `DirtyClass`, `DirtySet` (with `StageDirtyDetail`, `ArrDirtyDetail` slots) | lux-model | 02, 03, 04, 05, 06 handlers declare dirt |
| `CompiledShow`, `ParamTable`, `ShowSwap`, `PixelRemapJob`, `StateKey` (keyed by 02's `GraphInstanceId`), `StatePlan`, `StateObj`, `StateStore` (indexed array), Graveyard state grace pool, compile scheduler & swap protocol (normative for node-state transport, ERRATA E2) | lux-graph / lux-render (framework parts) | 02 (graph programs & node state, `migrate_into`), 03 (`CompiledStage`), 04 (OutputPlan, `OutputRtPackage` install ordering), 05 (MixerProgram, ModulationProgram, CueProgram, MappingTable, SessionRemap), 06 (ArrangementProgram) |
| `FrameOut` container (epoch = producer of `encoded`, S2), `frame_bus`, `OutputOverrides`, `FrameFlags`, Output timing contract (§4.5), `output_epoch_ack`, Render tick order (§8.1) | lux-render / lux-core | 04, 05, 06 |
| Channel inventory C1–C38 (§9), thread inventory (§3.1) | lux-core / lux-engine | all RT specs |
| `RtEvent` channel (Render → Control) | lux-core | 05 (clip started/stopped events incl. `song_secs`, `content_offset`, `transition`), 06 (recording), 02 (`NodeFault`) |
| `Diagnostic`, `Severity`, `LuxError`, `ValidationReason` | lux-core | all |
| Control protocol (`lux-api::proto`): methods, notifications, binary stream formats, TS types — incl. 07 R1–R10, R12–R16 and the 05 methods | lux-api | 07 (Studio), 08 (agents), tools |
| Permission model incl. `safety.config` (never agent-grantable) and `scan.run` (§15.2) | lux-api / lux-engine | 05, 04 (safety settings), 08 |
| MCP tools/resources registry and hooks (`McpToolProvider`, `McpResourceProvider`, `McpPromptProvider` traits) | lux-api | 08 registers prompts and AI-specific tools |
| `EngineHandle` trait (API → engine boundary; implemented in lux-engine) | lux-api | lux-engine |
| OSC trie generation (`OscTrie`) from `ParamRegistry` | lux-api (built on Compiler thread, consumed on IO) | 05 (mapping engine uses it for OSC input) |
| Journal hooks, runtime-state file, recovery orchestration | lux-engine | 06 (owns formats) |
| Health/telemetry model (`FrameStats`, `HealthIssue`, metrics registry) | lux-core / lux-engine | 04 (device health feeds), 07 (perf UI) |

```rust
/// Boundary between lux-api (tokio side) and the engine (Control thread). Keeps lux-api
/// depending only on lux-model types, per spine §13.
#[async_trait::async_trait]
pub trait EngineHandle: Send + Sync + 'static {
    async fn request(&self, client: ClientId, req: ControlRequest) -> Result<ControlResponse, LuxError>;
    fn subscribe(&self, client: ClientId, topic: Topic, filter: TopicFilter) -> Result<SubId, LuxError>;
    fn outbound(&self, client: ClientId) -> tokio::sync::mpsc::Receiver<Outbound>; // per-client queue
    fn readback(&self) -> arc_swap::Guard<Arc<ReadbackSnapshot>>;
    fn show(&self) -> arc_swap::Guard<Arc<CompiledShowInfo>>;     // read-only info (params, osc trie)
    fn preview(&self) -> &dyn PreviewHub;
    fn status(&self) -> EngineStatus;
}
```

### 25.2 What 01 consumes

| From | Item (type names as expected; final names owned by that spec) | Used for |
|---|---|---|
| **02 node-graph** | `Graph`, `Node`, `GraphCommand` + handler; `NodeRegistry` (param metadata per node type); `GraphCompiler::compile(&Document, GraphId, &CompileCx) -> Result<GraphProgram, Vec<Diagnostic>>` (run per graph inside the Compiler job, fanned out to Workers); `GraphProgram`; `GraphOwner` (`Clip{track, clip, voice}`, `Transition{track}`, `Insert`, `Modulator`, `Preview`) and `GraphInstanceId` = hash(GraphOwner); `ParamLayout` (per param slot: 01 `SlotId`); `ModSink`/`ModBlock`; `NodeStateDecl { slot, signature (fingerprint), init }` → `StateObj` creation; `StateMigrate` trait (`migrate_into`, run on Render); `RenderBackend` trait (`execute(&CompiledShow, &mut RtState, &mut StateStore, MonoNs)`); dependency sets (which props/canvases a program uses); `NodeFault` reporting; WASM/WGSL sandbox config | compile scheduling, state carry-over, render tick, quarantine |
| **03 stage-mapping** | `Stage` (Document part, embedding `lux-stage::output_doc` types whose fields 04 owns), `StageCommand` + handler; `StageCompiler::compile(&Stage, &StageRequests, &mut StageCompileCache) -> CompiledStage` (pixel_table, canvases, buffers, patch, channels, surfaces; supersedes `compile_pixel_table`, ERRATA E4) and `ensure(StageRequest)`; `PixelRemap` (identity = (emitter, wire node), 03 §8.5); `TopologyVersion`/`GeometryVersion`; `StageDirtyDetail`; prop dependency info for dirty propagation; importers invoked as commands (`Stage(Import…)`) | compile, previews (PixelTable order for pixel streams), OSC aliases for props (if exposed) |
| **04 output-protocols** | `compile_output_plan(&Stage, &PatchTable, &ChannelTable, &IcDb) -> OutputPlan` (ERRATA E4); `OutputRtPackage` + `OutputCmd` variants (`InstallPlan`, `ReplaceSocket`, `EnableDevice`, `Identify`, `TestPattern`); `EncodedBuffers` layout; `OutputScheduler`/TimerQueue incl. job kind `TcGen` (runs inside the Output thread loop); `TestPattern` enum and `ScanMode { program, devices }`; scan `ColorProgram`; `InputUniverseBank`; black templates per device; `DeviceHealth`, `OutputStats` (incl. `pattern_sent`); discovery events (`DeviceEvent`) for the `devices` topic; colour pipeline stage executed in Render (`ColorPipeline::run`) | Output thread, health, protocol notifications |
| **05 mixer-performance** | `Track`, `Bus`, `Master`, `Clip`, `Scene`, `ModRoute`, `CueList`, `MixerCommand`, `SessionCommand`, `ModulationCommand`, `MappingCommand`, `CueCommand` + handlers; `MixerProgram`, `ModulationProgram`, `CueProgram`, `MappingTable` (MIDI/OSC/HID → slot); `SessionState`, `SessionRemap`, `ClipOp`, `SceneOp`, `PerfOp`, `CueOp`, `ClipEvent` (control payload), `Quantize` concrete definitions; transport *input semantics* (tap, nudge, Link, MIDI clock, AudioFollow arbitration, flywheel) operating on 06's `TransportState`; `AudioFeatures`; `LinkSnapshot`, `MidiClockSnapshot`, `LinkCmd`; IO-thread input decoders | LiveOps, RtState composition, OSC fast path, readback |
| **06 arrangement-persistence** | `TransportState`, `TransportSnapshot`, `TransportSource`, `TransportOp`, `TransportEvent`, `TransportClock` (single transport owner, ERRATA E1) and the stop-semantics table (06 §7.4); `Arrangement`, `ArrangementCommand` + handler, `ArrangementProgram`, `ArrDirtyDetail`; read-only M0 loader subset; `ProjectStore::{load, save, migrate}` returning `Document`; snapshot serialization (`write_snapshot(&Document, dir)`); journal line format (we specify fields, 06 specifies file layout/versioning); `TimecodeDecoder` → `TcSnapshot`; `AssetStore` (content-addressed) | project lifecycle, autosave, recovery, timecode clock domain |
| **07 studio-ux** | Requirements only (no types consumed): UI expectations for gestures, presence, approval dialogs, safe-mode banner, history panel, show mode, lag/resync UX; protocol requests R1–R16 (all accepted here: R1–R10, R12–R16 in §10–§11; R11 is 05's) | protocol design validation |
| **08 ai** | `McpPromptProvider` implementations; AI-specific tools registered through `McpToolProvider` (e.g. `lux_generate_patch`), agent policy profiles; `AgentLiveGuard` hook; panic hook (cancel AI jobs, co-pilot Off); AI governor for the Workers sub-pool; branch usage patterns | MCP surface, safety |

---

## 26. Spine changes (folded into spine)

All eleven spine changes this spec proposed were **accepted** by ERRATA-review-1 and are **folded into the spine**; they are no longer proposals. The table records each one with the amendment the review attached, and where this spec now implements it.

| ID | Spine § | Verdict | Folded-in rule (with review amendments) | Implemented in |
|---|---|---|---|---|
| SC-1 | §5.1 | ACCEPT — folded into spine | **Supervisor** thread (RtHighest, sleeps 10 ms): heartbeats, stall detection, Render restart, systemd watchdog pings, crash-loop accounting. In M0 it only logs heartbeats. | §3.1, §16.1, §24 |
| SC-2 | §5.1, §5.3 | ACCEPT — folded into spine | Dedicated serial **Compiler** thread (latest-wins whole-show compiles; except M0, where Control compiles synchronously at load); **Graveyard** and **Preview** threads. 02's per-graph generation coalescing and Worker fan-out run *inside* the Compiler job; only the Compiler assembles `CompiledShow` (ERRATA E5). | §3.1, §7.1, §7.5 |
| SC-3 | §5.2 | ACCEPT — folded into spine | ControlState is single-writer (Render) via epoch-tagged `ControlEvent`s; readers use the `Readback` snapshot. | §5.3, §5.6, §9 |
| SC-4 | §5.3 | ACCEPT — folded into spine | `ArcSwap` + `ShowSwap` ring + epoch ack is the **only** state-install protocol (02 §8.5 plugs into it; grace pool on the Graveyard, ERRATA E2). `FrameOut.epoch`/`.show` identify the epoch of the **encoded bytes**, including on the GPU readback path (ERRATA E7). | §7.6, §8.2, §8.3 |
| SC-5 | §2.7, §5.2, §7 | ACCEPT — folded into spine | Commands (undoable Document mutations) vs LiveOps (ControlState operations). | §5.4, §6 |
| SC-6 | §4 | ACCEPT — folded into spine | `imbl` persistent collections for the Document. | §5.1 |
| SC-7 | §3 | ACCEPT — folded into spine | JSON-RPC 2.0 over WebSocket (`luxgraph.v1`) + 32-byte-header binary streams; MCP at `/mcp` + stdio bridge. | §10, §13 |
| SC-8 | §3 | ACCEPT — folded into spine | Ports 7700/tcp (HTTP/WS/MCP), 7701/udp (OSC). | §11, §12 |
| SC-9 | §5.4 | ACCEPT — folded into spine | Step 0 applies the pending ShowSwap; presentation time `t_k + L` explicit. Amended with SC-06-9: transport events are drained (1a) before the transport advance (1b), then arrangement (1c), then remaining events + launch scheduling (2) (ERRATA E19). | §4.3, §8.1 |
| SC-10 | §14 | ACCEPT — folded into spine | M0 has no network API (CLI/signals only); `lux-api` arrives in M1. 02's "live writes via API" and 07's M0 items moved accordingly (ERRATA E15). | §24 |
| SC-11 | §15 | ACCEPT — folded into spine | Input-to-photon target holds when p99 render ≤ ~1 ms with adaptive FrameLocked offset; otherwise `≤ P + p99_render + 1 ms`. The GPU colour path adds the readback latency; the CPU colour path below the ~200k-pixel threshold does not. | §4.5, §8.4 |

Accepted spine changes from other specs that this file implements: SC-03-1/SC-03-7 (`CompiledStage`, `StageDirtyDetail`, §7.2/§7.4), SC-03-5 as amended (port paths by physical port number, §5.2), SC-03-6 *rejected* and replaced by `lux-stage::output_doc` (§19.2), SC-04-2/3/4/5 (§3.1, §8, §9), SC-05-1/2/5/7/9/10 (§5, §6, §9, §16.2), SC-06-1/2/3/4/9 (§5.3, §5.6, §7.2, §8.1, §9), SC-07-2 (per-user presentation state is client-local; no engine API for it), SC-08-1/2/4/5 (§3.1, §5.4.1, §6.5, §15.2).

---

## 27. Open questions

| # | Question | Options | Recommendation |
|---|---|---|---|
| Q1 | Undo model with multiple clients | (a) global linear only; (b) per-client stacks; (c) global + selective "mine" | **(c)**: global for humans (Ableton-familiar), `scope: mine` with conflict check for agents and remote editors. |
| Q2 | Optimistic UI updates for document edits | (a) none — wait for patch; (b) client-side prediction with rollback | **(a)** for M1–M2 (local RTT < 5 ms); only live values/gestures echo locally. Revisit for high-latency remote editing. |
| Q3 | TLS on LAN by default | (a) off, token auth; (b) self-signed on by default with pinning | **(a)** in M2 with a clear warning for public binds; **(b)** default from M3 once Studio supports fingerprint pinning UX. |
| Q4 | Native (dylib) plugins | (a) never; (b) `abi_stable`-based plugins out of RT path; (c) in RT path | **(a)** until M6, then evaluate **(b)** for importers/encoders only; WASM + out-of-process extensions cover v1. |
| Q5 | Preview codec for surfaces/textures | raw RGBA, JPEG, WebP, H.264 via WebCodecs | JPEG (turbojpeg) for M1–M3 surfaces/node taps; pixels raw/lz4. H.264 (codec 4, client feature `video.h264`) added from M3 per 07 R6 for remote previews of large surfaces. |
| Q6 | Persist undo history across restarts | (a) no; (b) last N entries via journal; (c) full | **(b)** N = 200 rebuilt from journal; full history is not worth the storage/complexity. |
| Q7 | Linux RT acquisition on desktops | (a) SCHED_FIFO via rtkit/limits; (b) nice only | Try **(a)** (direct, then rtkit), fall back to (b) silently with a `doctor` hint; installs use systemd limits. |
| Q8 | Document storage | `imbl` persistent maps vs plain structs + explicit snapshot cloning | **imbl** (SC-6); benchmark 100k-prop stage edits in M1 and fall back to chunked `Arc<Vec>` for pixel position arrays (props store positions as `Arc<[Vec3]>` regardless). |
| Q9 | Render thread panic policy | restart thread vs abort process | **Restart thread** up to 3 times/60 s then safe-mode process restart (§16.4). |
| Q10 | Patch encoding | JSON Patch vs custom ops vs MessagePack | **JSON Patch (RFC 6902)** for debuggability and off-the-shelf client libs; hot data already goes over binary streams. |
| Q11 | MCP remote auth | static bearer vs OAuth 2.1 per MCP authorization spec | Static bearer tokens (v1, loopback default); implement OAuth 2.1 only if remote/cloud agents become a real use case (M6). |
| Q12 | `arm_on_boot` default | always false; true for `--serve` | **false** on desktop, **true** with `--serve` (installs must self-start after power loss). |
| Q13 | Live value persistence across project reopen (desktop) | restore live overrides or not | Restore only with `runtime.restore` (installs); desktop reopen starts from document values to avoid surprising "stuck" overrides. |
| Q14 | Where the colour pipeline runs (Render vs Output) | Render (spine §5.4 step 7) vs Output | **Resolved:** Render, as a two-pass kernel (SC-04-2 accepted); Output only latches, merges, overrides and sends. GPU-path epoch consistency per §8.2 (ERRATA E7). |
| Q15 | Single Output thread vs per-NIC | one thread vs N | One thread through M5 (sendmmsg batching suffices for ~1M pixels ≈ 6 000 universes at 40 Hz = 240k pps — VERIFY on target hardware); per-NIC threads in M6 if measurements require. |

---

Reconciled with ERRATA-review-1 (E-items: E1, E2, E3, E4, E5, E6, E7, E8, E9, E10, E11, E12, E13, E14, E15, E19, E20, E21, E22; spine verdicts SC-1–SC-11 folded in).
