# 04 — Output, Protocols, ICs & Colour

> **Status:** v0.2 draft, reconciled with `ERRATA-review-1.md` (normative; it overrides this file where they conflict). **Agrees with:** `00-architecture.md`, `01-engine-runtime-api.md` (threads §3.1, `FrameOut`, `OutputOverrides`, `OutputCmd`, epoch rules S1–S3, single channel table §9), `02-node-graph.md` (Frame semantics, W-channel contract §22.4), `03-stage-mapping.md` (`Controller`/`Port` document shape, `PatchTable`, `ChannelTable`, `CompiledStage`, `lux-stage::output_doc`), `05-mixer-performance.md` (master Frame arrives intensity-scaled and strobe-limited), `06-arrangement-persistence.md` (`TransportClock`, timecode generator semantics).
> The former deviations in §18 **Spine changes proposed** are resolved: all SC-04 items were accepted and are folded into the spine.
> **Conventions:** `VERIFY:` marks an external fact (byte layout, timing, chip parameter) that must be checked against the primary document or real hardware before implementation. Multi-byte fields are tagged **BE** (big-endian, network order) or **LE** (little-endian). Offsets are zero-based byte offsets from the start of the UDP payload. "RT thread" means Render or Output. "Must not allocate" means no heap allocation/free and no blocking syscalls in steady state (01 Invariant T1).

---

## Table of contents

0. Summary
1. Goals, non-goals, terminology
2. Crates, threads and data flow
3. Document model owned by 04 (embedded in 03's Stage)
4. Output plan compile
5. Colour pipeline (`lux-color`)
6. Power estimation and limiting; safety limits
7. Encoded buffers and the Render → Output handoff
8. Protocol encoders (byte level)
9. Serial and USB outputs
10. Output scheduler (`lux-output::rt`)
11. Sockets, interfaces and the network hub
12. Device health
13. Discovery
14. Input merge for passthrough (HTP/LTP/priority)
15. IC database (`lux-ic`)
16. Live-show edge cases and failure modes
17. Testing strategy
18. Spine changes proposed (resolved)
19. Milestone breakdown
20. Interfaces with other subsystems
21. Open questions

---

## 0. Summary

04 turns the mixer's linear-light `Frame` into bytes on wires, on time, without ever blocking.

1. **Compile, don't interpret.** `compile_output_plan` turns the Stage's controllers and ports (with their embedded 04 payloads), 03's compiled `PatchTable` and `ChannelTable` (from `CompiledStage`) and the IC database into an immutable `OutputPlan`. It contains channel segments (pixel range → byte range), a per-port `ColorProgram` (matrices, LUTs, extraction plan), a power model, packet header templates and every buffer size. The Render and Output threads only execute it.
2. **The colour pipeline runs in Render** (confirms 01 Q14). It is a two-pass kernel. Pass A runs brightness, calibration, gamut handling, white/extra-emitter extraction and the device response; it writes duty values and per-zone current sums. Pass B applies the power limiter, the output encoding curve, dithering, quantization and channel order, and writes **wire-layout payload bytes** into `EncodedBuffers`.
3. **Output only latches, patches headers and sends.** Each device copies its payload out of the triple buffer when its frame is due (*latch*). It then sends packets as scatter/gather `(header template, payload slice)` pairs: `sendmmsg` on Linux, `WSASendTo` with buffer arrays on Windows, and `sendmsg` loops on macOS. All sockets are non-blocking and preallocated.
4. **One scheduler for everything that transmits.** Data packets, sync packets (ArtSync, E1.31 sync), periodic discovery (ArtPoll, E1.31 universe discovery, DDP status queries), keep-alives and generated timecode/multisync packets (`TcGen` jobs: Art-Net Timecode, FPP multisync master; ERRATA E12) are all jobs in a fixed-capacity timer queue on the Output thread. This keeps 01 Invariant T2 strict: Output is the only thread that writes to sockets. The IO thread does all *receiving* (replies, input universes) on shared socket handles.
5. **Protocols and ICs are data plus encoders** (spine principle 6). Adding a protocol means one `EncoderKind` variant with a template builder and a header patcher. Adding a chip means one JSON entry in `lux-ic/data/ics.json`.
6. **Linear light all the way to the PWM.** LED PWM duty is linear in emitted light, and internal values are linear. So the default output curve is **identity**. The only curves applied are a device-response linearization and a compensation for receivers that apply their own gamma. A "look" curve is optional and explicit (§5.7). This sharpens spine §10's ordering (SC-04-1, accepted and folded into the spine).
7. **Show safety:** black templates, hold-last-frame, stream-terminated on disarm, PSU-aware power limiting with instant attack and slow release, per-channel duty caps, a global send budget, and health that degrades per device and never globally.

---

## 1. Goals, non-goals, terminology

### 1.1 Goals

| # | Goal | Measure |
|---|---|---|
| G1 | Pacing jitter < 1 ms p99 per device (spine §15) | `lux_output_send_lateness_us` histogram, netns integration test |
| G2 | Zero allocations in Render colour pass and Output loop in steady state | Allocation guard (01 §19) in CI |
| G3 | Byte-exact protocol encoders | Golden-packet tests plus Wireshark/tshark dissector cross-check |
| G4 | 1M pixels ≈ 6,000 universes at 40–60 Hz from one Output thread on a desktop; 100k pixels at 40 Hz on a Pi 5 | Bench (§17.6) |
| G5 | Never exceed configured PSU current, never send NaN-derived garbage, never stop sending on errors | Property tests, chaos tests |
| G6 | Live edits to the output plan never glitch unrelated devices | Per-device plan carry-over (§10.7) |
| G7 | Colour accurate when calibrated, and maximally bright when the user chooses so | Calibration tests (§17) |

### 1.2 Non-goals

* Video outputs (display windows, NDI/Spout/Syphon, LED-processor HDMI). Their protocol layer is in **03** (`SurfacePlan`). 04 only reserves the scheduler hooks (§10.9).
* Fixture definitions (GDTF/OFL parsing) are **03**. 04 consumes resolved channel layouts (03 `PatchSegment::Dmx` slot layouts and the `ChannelTable`).
* DMX/Art-Net/sACN *input as control* (mapping to parameters) is **05**. 04 owns only input **merge for passthrough** (§14) and the shared packet decoders.
* Vendor configuration push (Falcon, FPP, Advatek, WLED JSON) is M6. Its interfaces are sketched in §13.6.
* RDM (E1.20 over Art-Net/sACN) is not in M0–M5 (Q-04-10).

### 1.3 Terminology

| Term | Meaning |
|---|---|
| **Controller / device** | A network or serial endpoint that receives one protocol at one destination (03 `Controller`). Within 04 code it is `DeviceIdx`. One physical box with two protocols is two devices. |
| **Port** | A physical pixel output (03 `Port`): one IC type, colour order, start address, pixel count. |
| **Stream** | The contiguous logical byte space of a device: a universe sequence for DMX-like protocols, a byte-offset space for DDP/KiNET-PORTOUT/OPC. |
| **Universe slot** | One DMX-like universe: up to 512 channels, plus its start code. |
| **Segment** | A run of PixelTable indices mapped into a run of stream bytes with one channel layout (§4.4). |
| **Duty** | Linear PWM fraction ∈ [0,1] for one emitter channel after colour processing and before encoding/quantization. |
| **Latch** | The moment Output copies a device's payload from the latest `FrameOut` into its own buffer. |
| **Job** | A scheduled transmit action: frame start, slice, sync, poll or keep-alive. |
| **Sync group** | A set of universes or devices that share one sync packet (ArtSync per interface, or an E1.31 sync universe). |

---

## 2. Crates, threads and data flow

### 2.1 Crates

| Crate | Content | Depends on |
|---|---|---|
| `lux-ic` | `IcSpec`, `IcDb`, embedded `data/ics.json`, timing/refresh calculators | `lux-core` |
| `lux-stage::output_doc` (module in 03's crate; may be split into a tiny `lux-output-doc` crate) | **Data-only output document types** whose fields are specified by 04 (§3): `ControllerOutput`, `PortOutput`, `ProtocolSettings`, `UniverseLayout`, `ColorProfile`, `Calibration`, `LookCurve`, `EncodeCurve`, `PowerModel`, `Psu`, `InjectionZone`, `SafetyCaps` and their leaf enums. serde + JsonSchema + specta only, no runtime code | `lux-core`, `lux-ic` only |
| `lux-color` | `ColorProgram` (compiled from `output_doc::ColorProfile`), CPU SIMD kernels, WGSL kernel source, CCT/primaries math, power limiter, dither | `lux-core`, `lux-ic`, `lux-stage` (for `output_doc`) |
| `lux-output` | Validation of the `output_doc` payloads, `compile_output_plan`, `OutputPlan`, encoders (incl. timecode/multisync generators for `TcGen` jobs), packet templates, decoders (shared with IO input and the virtual receiver), `OutputScheduler`, `NetHub`, health aggregation, discovery parsers, serial writers | `lux-core`, `lux-ic`, `lux-stage` (`output_doc`, `PatchTable`, `ChannelTable`, `PixelTable`), `lux-color` |
| `tools/lux-recv` | Virtual receiver (M0; the only receiver, ERRATA E15): binds Art-Net/sACN/DDP, decodes with `lux-output::decode`, renders terminal and spatial PNG output via 03's `layout_json` | `lux-output` |

Dependency direction follows spine §13 as amended by ERRATA E3: `core ← ic ← stage(output_doc) ← color ← output`. `lux-stage` embeds the `output_doc` types in its `Controller`/`Port` and **never** depends on `lux-color` or `lux-output`, so there is no crate cycle (this replaces the rejected SC-03-6). `lux-output` and `lux-color` never depend on tokio. mDNS and HTTP discovery live in `lux-engine` glue (tokio side) and push results through the same `DeviceEvent` channel (§13).

### 2.2 Thread responsibilities

| Thread (01 §3.1) | 04 work | May block | May allocate |
|---|---|---|---|
| Compiler (M0: Control, synchronous full compile; there is no Compiler thread in M0) | `compile_output_plan`, build `ColorProgram`s, LUTs, header templates; prebuild `OutputRtPackage` (§10.7) | yes | yes |
| Control | Creates/rebinds sockets through `NetHub` (§11); pushes `OutputCmd`s; aggregates `OutputStats` and `DeviceEvent`s into `DeviceHealth`; emits the `devices` topic | yes | yes |
| Render (+ pool) | Colour pipeline pass A/B into `FrameOut.encoded` (§5, §7) | **no** | **no** |
| **Output** | Latch, merge (§14), overrides, header patch, scatter send, sync, periodic discovery transmit, `TcGen` timecode/multisync transmit (§10.6), stats | **no** (non-blocking sockets only) | **no** |
| IO | Receives on shared sockets: ArtPollReply, DDP replies, sACN discovery, input universes (writes `InputUniverseBank`) and ICMP-derived errors | yes (poll with timeout) | outside fast path |
| **Serial writer** (one per serial device, M3; §9, SC-04-3, 01 §3.1) | Blocking writes to the TTY/FTDI handle from the `serial_slots` latest-wins ring (01 C32) fed by Output | yes (its own thread only) | no (steady state) |
| Workers / tokio | mDNS browse, WLED `/json/info` HTTP, vendor APIs (M6) | yes | yes |

### 2.3 End-to-end flow

```
Render tick k
  mixer → master Frame (linear RGBW f16/f32, premultiplied α — 02 §3.8)
  mixer has already applied /master/intensity and 05's strobe limiter (ERRATA E8)
  ColorPass A  (per port segment, parallel chunks on render pool / GPU compute)
     brightness (output · port · prop) → look curve → calibration matrix → gamut map
     → explicit-W merge + extraction → device response LUT → safety caps
     → duty[] scratch + zone current partial sums                     (order = §5.1, ERRATA E16)
  reduce zone sums → PowerLimiter.update(dt) → per-(zone,class) scale
  ColorPass B
     duty·scale → safety caps → encode curve → dither → quantize 8/16 → order → wire bytes
  frame_bus.publish(FrameOut{ encoded, epoch, show })   // epoch/show = the epoch that produced `encoded` (01 S2)
Output thread
  for each due job: latch(device) ← copy payload slice from latest FrameOut (or hold/black)
     apply passthrough merge, blackout/dim/stall overrides
     for each packet: patch header (seq, push flag) → SendBatch.push(iov[hdr, payload])
  flush SendBatch (sendmmsg) → stats
  sync jobs: after the last slice of a sync group, + guard → sync packet
  TcGen jobs (M4): Art-Net Timecode / FPP multisync from transport_clock (01 C22)
IO thread
  recv replies/input → DeviceEvent / InputUniverseBank
Control
  OutputStats + DeviceEvents → DeviceHealth state machines → `devices` topic, diagnostics
```

---

## 3. Document model owned by 04 (embedded in 03's Stage)

03 owns `Controller`, `Port` and their placement in `stage/`. Per ERRATA E3 the split is:

* **03 `Controller`** keeps identity (`id`, `name`, vendor model), the **transport endpoint** (`Transport::Udp { ip, port }` / `Serial { path, baud }` / `Usb` / `Virtual`), `ports` and their `runs`, `enabled` (the only enable flag), `tags` and the discovery binding. **03 `Port`** keeps the physical port number `index`, `kind`, the single addressing description `PortAddressing` (`Sequential` | `Absolute { universe, start_channel }` | `PortNative`), `ic: Option<IcRef>`, `color_order`, `null_pixels_start`/`null_pixels_end`, `reverse`, `grouping` (type `Grouping`, defined here, §4.6), `max_pixels` and `runs`.
* **04** specifies everything protocol-, timing-, colour- and power-related, as the payloads `ControllerOutput` (embedded as `Controller.output`) and `PortOutput` (embedded as `Port.output`). The former 03 fields `rate_hz`, `universe_size`, `Transport::Udp.iface`, `Port.gamma`, `Port.brightness` and `Port.max_current_ma` do not exist; their meaning is carried only by `DeviceTiming::FreeRun{hz}`, `UniverseLayout.channels_per_universe`, `ControllerOutput.interface`, `EncodeCurve`/`LookCurve` (SC-04-1 look/encode split), `PortOutput.brightness` and `PortOutput.max_current_a`. Conversely, 04's earlier `ControllerOutput.enabled` and `PortOutput.{ic, color_order, start, null_pixels, end_null_pixels, reverse}` are gone: 04 reads those from 03's `Controller`/`Port`/`PatchPort`.
* The types below are **data-only** and live in `lux-stage::output_doc` (serde + JsonSchema + specta; depends only on `lux-core` and `lux-ic`). Their field specs are owned here; `lux-output`/`lux-color` interpret and validate them. There is one name for the protocol payload: `ProtocolSettings`.

Commands are 03's `StageCommand::Controller(...)`/`Port(...)` variants carrying these payloads. Handlers declare `DirtyClass::OUTPUT_PLAN` with the controller id (01 §7.2). (No commands exist in M0: the M0 loader deserializes `stage/controllers.json` directly into the Document.)

```rust
// lux-stage::output_doc  (data-only; serde + JsonSchema + specta; field specs owned by 04)

pub struct ControllerOutput {                  // embedded in 03 Controller (as `output`)
    pub protocol: ProtocolSettings,
    pub interface: InterfaceSel,               // which NIC (§11); replaces 03's former `Transport::Udp.iface`
    pub timing: DeviceTiming,                  // replaces 03's former `rate_hz`
    pub pacing: Pacing,
    pub sync: SyncSel,
    pub color_default: ColorProfileRef,        // ports inherit unless overridden
    pub black_template: BlackTemplateSel,      // §7.4
    pub passthrough: Vec<PassthroughRule>,     // §14
    pub health: HealthSettings,
}
// `enabled` lives only on 03's Controller (live at /outputs/{controllerId}/enabled).

pub enum InterfaceSel { Auto, ByName(String), ByIp(IpAddr), ByMac([u8;6]) }   // M0: ByIp (static) only

pub enum DeviceTiming {
    FrameLocked { offset: OffsetSel },         // 01 §4.5
    FreeRun { hz: f32 },                       // own grid
}
pub enum OffsetSel { Adaptive, FixedUs(u32) }

pub enum Pacing {
    Burst,                                     // all packets at the job time
    Spread { window_frac: f32 /*0..0.9 of period*/, max_burst: u16 },
}

pub enum SyncSel { None, Auto, Group(SyncGroupId) }   // Auto: protocol default group per interface

pub enum ProtocolSettings {
    ArtNet(ArtNetSettings),
    Sacn(SacnSettings),
    Ddp(DdpSettings),
    KinetV1(KinetSettings),
    KinetV2(KinetSettings),
    Tpm2Net(Tpm2NetSettings),
    Opc(OpcSettings),
    WledUdp(WledUdpSettings),
    SerialTpm2(SerialSettings),
    Adalight(SerialSettings),
    EnttecPro(SerialSettings),
    OpenDmx(SerialSettings),
}

/// How a unicast-capable protocol reaches its receiver. The IP and port come from 03's transport
/// endpoint (`Transport::Udp { ip, port }`); 04 never stores a second copy of them.
pub enum Destination {
    Endpoint,                                  // unicast to Controller.transport ip:port (port default per protocol)
    DirectedBroadcast,                         // subnet broadcast of the selected interface
    LimitedBroadcast,                          // 255.255.255.255
    Unicast(IpAddr),                           // only for senders that are not controllers (e.g. 06 TcGenerator targets)
}

/// Packing conventions only (ERRATA E3). Start universe / start channel are 03's `PortAddressing`.
pub struct UniverseLayout {
    pub channels_per_universe: u16,            // default 510 for RGB pixels, 512 for RGBW/DMX (≤512); replaces 03's former `universe_size`
    pub split_pixels: bool,                    // default false (§4.5)
    pub rgb_pixels_per_universe: Option<u16>,  // convention override; default 170
    pub rgbw_pixels_per_universe: Option<u16>, // default 128
    pub always_full_universe: bool,            // pad to 512 (some receivers need it); default false
}

pub struct ArtNetSettings {
    pub dest: Destination,                     // Endpoint (default) | DirectedBroadcast | LimitedBroadcast
    pub layout: UniverseLayout,
    pub sequence: bool,                        // default true
    pub sync: bool,                            // send ArtSync; default false (Q-04-6)
    pub poll: bool,                            // participate in ArtPoll health; default true
}

pub struct SacnSettings {
    pub transport: SacnTransport,              // Multicast | Unicast (to the 03 transport endpoint ip)
    pub layout: UniverseLayout,
    pub priority: u8,                          // 0..=200, default 100
    pub source_name: Option<String>,           // default "LuxGraph <engine name>"
    pub cid: Option<Uuid>,                     // default engine CID (Q-04-1)
    pub sync_universe: Option<u16>,            // None = no sync
    pub preview: bool,                         // Preview_Data bit for visualizer-only streams
    pub send_discovery: bool,                  // default true
    pub keepalive: Keepalive,                  // §10.6
}

pub struct DdpSettings {
    pub dest: Destination,                     // port from the 03 endpoint, default 4048
    pub max_payload: u16 /*1440*/,
    pub data_type: DdpTypeSel,                 // Auto | Legacy0x01 | Explicit(u8)
    pub dest_id: u8 /*1*/,
    pub timecode: bool,                        // default false
    pub push: PushMode,                        // LastPacket (default) | BroadcastPush (§8.3b)
}

pub struct KinetSettings { pub ports: u8 }                         // ip from the 03 endpoint
pub struct Tpm2NetSettings { pub dest: Destination, pub max_payload: u16 /*1490*/ }
pub struct OpcSettings { pub channel: u8 }                         // host/port from the 03 endpoint (default 7890)
pub struct WledUdpSettings { pub dest: Destination, pub mode: WledMode, pub timeout_s: u8 } // port default 21324
pub enum WledMode { Auto, Warls, Drgb, Drgbw, Dnrgb }

pub struct SerialSettings { pub led_count_hint: Option<u32> }      // path/baud from 03 `Transport::Serial`

pub struct HealthSettings { pub expect_reply: ReplyExpect, pub offline_after_ms: u32, pub alert: bool }
pub enum ReplyExpect { Auto, None, ArtPollReply, DdpStatus, TcpConnected }
```

```rust
// embedded in 03 Port (as `output`) — which pixels it carries, its addressing, IC, colour order,
// nulls, reverse and grouping are 03's Port fields (ERRATA E3)
pub struct PortOutput {
    pub ic_override: Option<IcOverride>,       // channel order/current/depth overrides of 03 `Port.ic` (resolved in IcDb, §15)
    pub bit_depth: BitDepthSel,                // Auto (from IC/profile) | B8 | B16
    pub group_sample: GroupSample,             // for Grouping::ControllerGroups (§4.6): Average (default) | First
    pub brightness: f32,                       // 0..1 linear, default 1 (replaces 03's former `Port.brightness`)
    pub color: Option<ColorProfileRef>,        // else ControllerOutput.color_default
    pub max_current_a: Option<f32>,            // port fuse; feeds power model (replaces 03's former `Port.max_current_ma`)
    pub zone: Option<InjectionZoneId>,         // power injection mapping (§6)
    pub priority_class: u8,                    // 0 (lowest)..7, for priority power limiting
}

/// Type of 03 `Port.grouping` (output_doc, semantics §4.6).
pub enum Grouping { None, ControllerGroups(u16), ReplicateInStream(u16) }
pub enum GroupSample { Average, First }
```

Power and colour profiles are top-level stage entities (files `stage/power.json`, `stage/color_profiles.json`; schemas owned here, the file layout owned by 06 §16.1). They are also `output_doc` types:

```rust
pub struct ColorProfile {                      // §5
    pub id: ColorProfileId, pub name: String,
    pub calibration: Calibration,
    pub white_point: WhitePointSel,
    pub extraction: ExtractionSettings,
    pub response: ResponseCurve,
    pub encode: EncodeCurve,
    pub look: LookCurve,
    pub dither: DitherSel,
    pub bit_depth: BitDepthSel,                // Auto (from IC) | B8 | B16
    pub caps: SafetyCaps,                      // §6.6
}

pub struct PowerModel {                        // §6
    pub psus: Vec<Psu>,
    pub zones: Vec<InjectionZone>,
    pub global_cap_a: Option<f32>,
    pub policy_default: LimitPolicy,
    pub attack_ms: f32 /*0*/, pub release_ms: f32 /*500*/,
}
```

**Parameter paths** (spine §7). The following are registered with `ParamRegistry` and are modulatable, MIDI-mappable and automatable. Ports are addressed by their **physical port number** (03 `Port.index`), which is stable by definition (SC-03-5 as amended, ERRATA E4); there is no port id.

| Path | Type | Range | Notes |
|---|---|---|---|
| `/outputs/{controllerId}/brightness` | Scalar | 0..1 | linear multiplier |
| `/outputs/{controllerId}/enabled` | Bool | | live toggle of 03 `Controller.enabled`; disabled → device sends black, then stops (§10.8) |
| `/outputs/{controllerId}/cct` | Scalar | 1800..12000 K | only when `white_point = Cct{..}` |
| `/outputs/{controllerId}/white_amount` | Scalar | 0..1 | extraction amount |
| `/outputs/{controllerId}/ports/{portIndex}/brightness` | Scalar | 0..1 | `{portIndex}` = physical port number |
| `/power/psus/{psuId}/limit_a` | Scalar | 0..rated | live derating |
| `/power/global_cap_a` | Scalar | | |

There is **no** `/master/brightness` input and no limiter-multiplier input (ERRATA E8, SC-05-2, SC-05-9). 05 applies `/master/intensity` linearly in the mixer and applies its strobe limiter to the master Frame before the colour pipeline, so the Frame 04 receives is already intensity-scaled and strobe-limited. 04 keeps only the per-output/per-port brightness and power limiting.

`SafetyCaps` and `PowerModel` edits (and the PSU/global-cap params when written from outside the document) require the `safety.config` permission, which is never grantable to agents (SC-08-1, 01 §15.2, ERRATA E22).

---

## 4. Output plan compile

### 4.1 Signature

```rust
pub fn compile_output_plan(
    stage: &Stage,                     // 03 document part: controllers + ports with embedded ControllerOutput/PortOutput,
                                       //   power model, colour profiles (output_doc types)
    patch: &PatchTable,                // 03 §12.3 (CompiledStage.patch): per controller → ports → PatchSegments in wire order
    channels: &ChannelTable,           // 03 §11.4 (CompiledStage.channels): non-pixel DMX attributes referenced by DmxSlot::Attr
    pixels: &PixelTable,               // 03 compiled (len, emitter classes; validation and I0440 only)
    ics: &IcDb,
    prev: Option<&OutputPlan>,         // reuse unchanged devices by pointer (incremental, M1+)
    dirty: &SmallSet<ControllerId>,
    net: &NetSnapshot,                 // interfaces known at compile time (for validation only)
    cx: &CompileCx,                    // render_hz, settings, cancel flag
) -> Result<OutputPlan, Vec<Diagnostic>>;
```

The caller (Compiler thread; Control in M0) passes `&show.stage.patch` and `&show.stage.channels` from the `CompiledStage` it just built (01 §7.4, 01 §25 `StageCompiler::compile`). The former `PortPixelMap` and `FixtureChannelMaps` inputs no longer exist (ERRATA E4): 03's `PatchTable` already contains the pixel ranges per port in wire order (after `reverse`, nulls and gaps), and its `PatchSegment::Dmx` slot layouts plus the `ChannelTable` replace the fixture channel maps.

Compile is **per device**. Unchanged devices are carried by `Arc` from `prev` (dirty propagation per 01 §7.2: `OUTPUT_PLAN(c)` recompiles only `c`). A stage change that alters PixelTable indices makes 03 recompile the affected `PatchController`s (03 recompiles the PatchTable only for dirty controllers or on a topology change); 04 recompiles exactly the devices whose `PatchController` changed. Change detection is **per `PatchController`** (pointer identity of the shared entry, or its version when 03 publishes one), not per port map.

**Mapping of 03 patch segments to 04 segments** (per `PatchPort`, in wire order):

| 03 `PatchSegment` | 04 result |
|---|---|
| `Pixels { first, len, step, emitter }` | one or more pixel `Segment`s (`pix_start = first`, `pix_step = step` (±1), split by universe/packet placement §4.5, grouping §4.6) |
| `Dark { nodes }` | no segment: `nodes · bytes_per_px` zero bytes in the stream (cursor advance); the bytes stay zero from the black template |
| `Dmx { fixture, address, footprint, layout }` | one DMX `Segment` per fixture with a per-fixture `ChannelLayout` built from `layout: [DmxSlot]`: `Cell{pixel, emitter, byte}` → colour slot fed by the colour pass (coarse/fine for 16-bit), `Attr{entry, byte}` → slot read from Render's `ChannelValues` for `ChannelTable` entry `entry`, `Const(v)` → `Emitter::Fixed(v)`, `Unused` → 0. Footprint overlap is already rejected by 03 (S0805); 04 still checks E0401 across ports. |

### 4.2 OutputPlan

```rust
pub struct OutputPlan {
    pub epoch_hint: u64,
    pub devices: Arc<[Arc<DevicePlan>]>,          // DeviceIdx = position
    pub color_programs: Arc<[Arc<ColorProgram>]>, // deduplicated by profile hash × IC layout
    pub segments: Arc<[Segment]>,                 // all devices, sorted by (device, dst_off)
    pub power: Arc<PowerPlan>,
    pub sync_groups: Arc<[SyncGroupPlan]>,
    pub periodic: Arc<[PeriodicJobPlan]>,         // ArtPoll, sACN discovery, DDP status query
    pub tc_gens: Arc<[TcGenPlan]>,                // Art-Net Timecode / FPP multisync generators (§8.9, M4; empty before)
    pub arena_bytes: u32,                         // EncodedBuffers payload arena size (64-B aligned regions)
    pub scratch_duty_len: u32,                    // f32 duty scratch length (channels)
    pub dither_state_len: u32,                    // channels with dithering
    pub passthrough: Arc<[PassthroughPlan]>,
    pub diagnostics: Arc<[Diagnostic]>,
    pub stats: PlanStats,                         // universes, packets/frame, bytes/frame per NIC
}

pub struct DevicePlan {
    pub id: ControllerId,
    pub key: DeviceKey,                           // stable hash: id + protocol + dest (carry-over key)
    pub protocol: EncoderKind,                    // §8 (holds static protocol config)
    pub socket: SocketKey,                        // resolved by NetHub (§11)
    pub dest: SocketAddr,                         // or serial index
    pub timing: DeviceTimingRt,                   // period_ns / offset
    pub pacing: Pacing,
    pub sync_group: Option<u16>,
    pub payload: Range<u32>,                      // region in EncodedBuffers arena
    pub packets: Box<[PacketPlan]>,               // in send order
    pub header_templates: Box<[u8]>,              // concatenated, prefilled headers
    pub black: Box<[u8]>,                         // black template (len = payload len)
    pub enc_curve_class: u8,                      // for dim LUT (§10.5)
    pub max_hz: f32,                              // min over ports' IC refresh limits & protocol limits
    pub health: HealthSettings,
}

pub struct PacketPlan {
    pub hdr: Range<u32>,                          // into header_templates
    pub payload: Range<u32>,                      // relative to DevicePlan.payload.start
    pub seq_slot: u16,                            // which sequence counter this packet advances
    pub universe: u16,                            // for stats/merge/change detection (or 0)
    pub flags: PacketFlags,                       // LAST_OF_FRAME (DDP push), TRAILER_LEN, ...
    pub trailer: Option<Range<u32>>,              // e.g. TPM2 end byte 0x36 template
}
```

### 4.3 Compile algorithm (per device)

```text
fn compile_device(c: &Controller, pc: &PatchController, ...) -> Result<DevicePlan, Diags>:
  enc   = EncoderKind::from(c.output.protocol, c.transport) // validate static settings; dest from 03 endpoint
  space = enc.address_space()                               // Universes{first,last,max_ch} | Bytes{max} | Pixels{max}
  cursor = space.origin()
  segs = []
  for pp in pc.ports (03 wire/port order):                  // PatchPort; pp.index = physical port number
      port = c.ports[pp.index]                              // 03 Port + embedded PortOutput
      ic   = ics.resolve(port.ic, port.output.ic_override)? // E0410 unknown IC
      lay  = ChannelLayout::from(ic, port.color_order, bit_depth(port, ic, enc))
             // e.g. GRB 8-bit: bytes_per_px=3, slots=[G,R,B]; RGBW16: 8 bytes [R_hi,R_lo,...]
      start = resolve_start(pp.addressing, cursor, space)   // 03 PortAddressing: Sequential → cursor;
                                                            //   Absolute{universe, start_channel}; PortNative → encoder rule
                                                            //   (DDP: byte offset = running sum of previous ports)
      for seg in apply_grouping(pp.segments, port.grouping, port.output.group_sample):   // §4.6
          match seg:
            Dark{nodes}  => start = emit_zero(start, nodes * lay.bytes_per_px, space)  // nulls, gaps, hidden nodes
            Pixels{..}   => for piece in place_run(seg, lay, start, space):            // §4.5 split policy
                               segs.push(Segment{ pix: piece.pix, dst: piece.dst, layout: lay.id,
                                                  color: color_prog_idx(port), zone: zone_idx(port),
                                                  class: port.output.priority_class, port: port_idx })
                            start = advanced
            Dmx{..}      => segs.push(dmx_segment(seg, channels)); start = advanced     // DmxSlot layout
      cursor = max(cursor, start)
      validate_port_refresh(ic, pp.wire_nodes, cx.render_hz) // W0420 if IC chain can't refresh at rate
  validate_overlaps(segs)                                   // E0401 overlapping channels
  universes = space.used_units(segs)                        // set of universes / byte extent
  payload_layout = layout_payload(enc, universes)           // per packet payload ranges in device region
  packets = enc.build_packets(payload_layout)               // §8: header templates + PacketPlan
  black = build_black(c.output.black_template, pc /* Dmx safe values */, payload_layout)
  max_hz = min(protocol_limit(enc), min(port_refresh_limits), dmx_limit if physical DMX)
  return DevicePlan{...}
```

Every segment's `dst` is an offset into the device payload region in wire layout. A universe payload region is exactly the DMX data (after the start code for sACN). Gaps (unused channels, nulls, padding) are zero in the black template. Render initializes them once per arena (Render copies the black/zero template when a new `EncodedBuffers` is installed) and never touches them again.

### 4.4 Segments and channel layouts

```rust
#[derive(Copy, Clone)]
pub struct Segment {
    pub pix_start: u32,          // PixelTable index of first pixel in stream order
    pub pix_step: i32,           // +1 or -1 (reverse), or ±stride for grouping-sample
    pub count: u32,              // pixels in this segment
    pub dst: u32,                // byte offset in arena (absolute)
    pub dst_stride: u16,         // bytes per pixel in stream (= layout.bytes_per_px * replicate)
    pub layout: u16,             // ChannelLayoutIdx
    pub color: u16,              // ColorProgramIdx
    pub zone: u16,               // power zone idx (u16::MAX = unassigned)
    pub class: u8,               // priority class
    pub replicate: u8,           // ReplicateInStream factor (1 = none)
    pub duty_base: u32,          // index into duty scratch (channels)
    pub dither_base: u32,        // index into dither state (u32::MAX = none)
}

pub struct ChannelLayout {
    pub emitters: SmallVec<[Emitter; 6]>,        // logical emitter per output slot, in wire order
    pub depth: BitDepth,                         // B8 | B16 (MSB first) | Packed(IcPacking) for SPI-ish via serial
    pub bytes_per_px: u8,
}
pub enum Emitter { R, G, B, W, Ww, Cw, A, Uv, Lime, Fixed(u8) /* constant byte, e.g. dimmer=255 */ }
```

Fixture pixel bars (03 `PatchSegment::Dmx` with its `DmxSlot` layout) compile to segments with colour slots for each cell (`DmxSlot::Cell`), `Fixed` slots for constants (`DmxSlot::Const`, e.g. strobe = 0) and attribute slots whose bytes Render copies from `ChannelValues` (`DmxSlot::Attr`, e.g. a master dimmer from the `ChannelTable`, 03 §11.4–§11.5). Movers' pan/tilt are out of scope until M6.

### 4.5 Universe placement and pixel splitting

Policy for universe address spaces:

| Setting | Behaviour |
|---|---|
| `split_pixels = false` (default) | A pixel never straddles universes. Pixels per universe = `floor(channels_per_universe / bytes_per_px)`, or the convention override. Defaults: RGB 8-bit → **170** px (510 ch); RGBW 8-bit → **128** (512); RGBWW 8-bit → 102 (510); RGB 16-bit → 85 (510); RGBW 16-bit → 64 (512). Remaining channels in the universe are zero (and not sent unless `always_full_universe`). |
| `split_pixels = true` | The channel stream is continuous. A pixel may straddle universes, and every universe is fully used (512). Needed for controllers configured this way (some xLights setups). |
| Conventions override | `rgb_pixels_per_universe` / `rgbw_pixels_per_universe` force e.g. 170/128, or other values such as 168 used by some controllers. |
| Multiple ports in one universe | Allowed with 03 `PortAddressing::Absolute{universe, start_channel}`; overlap → E0401. |

```text
fn place_run(run, lay, start, space):  // Universes space, no split
  ppu = pixels_per_universe(lay)
  u, ch = start
  i = 0
  while i < run.len:
     room_px = (if split: INF else (ppu - (ch / lay.bytes_per_px)))
     if room_px == 0: u += 1; ch = 0; continue
     n = min(room_px, run.len - i)
     if split: n = handled by byte-level placement (segment may end mid-pixel → split into
               a "partial pixel" segment pair: first k slots in u, remaining slots in u+1;
               represented as two segments with slot_mask)   // Segment.layout gets a sub-layout id
     yield piece(run[i..i+n], dst = region(u) + ch)
     ch += n * lay.bytes_per_px; i += n
```

Split pixels are represented by two segments over the same pixel, each with a **sub-layout** (a contiguous range of the pixel's slots). The colour pass computes the pixel once in pass A (duty scratch is keyed per pixel-channel). Pass B writes the slots of each sub-layout, so no colour work is duplicated.

Address limits: Art-Net port-address 0..=32767 (E0402 if exceeded). sACN universes 1..=63999 (E0403). 64214 is reserved for discovery.

### 4.6 Grouping

The mode is 03's `Port.grouping: Grouping` (type defined in `output_doc`, §3); `PatchPort.wire_nodes` counts logical nodes before grouping.

| Mode | Meaning | Plan effect |
|---|---|---|
| `ControllerGroups(g)` | The controller repeats each received pixel *g* times (the controller's "grouping" setting) | The stream carries `ceil(n/g)` pixels. The colour pass uses the **linear average** of each group of g pixels (default), or the first pixel (`PortOutput.group_sample = First`). The power model multiplies current by g. |
| `ReplicateInStream(g)` | We write each logical pixel g times | `replicate = g`; Pass B writes the same bytes g times. Power × g. |
| 12 V WS2811 "1 IC = 3 LEDs" | Not grouping. It is IC data (`pixels_per_ic`, `leds_per_channel`) used only for power | — |

### 4.7 Diagnostics (codes)

| Code | Severity | Condition |
|---|---|---|
| E0401 | error | Overlapping channel ranges on a device |
| E0402 | error | Art-Net port-address > 32767 |
| E0403 | error | sACN universe ∉ 1..=63999 |
| E0404 | error | DMX-limited protocol (WLED WARLS: 255 px; serial DMX: 512 ch) exceeded |
| E0405 | error | `PatchPort.index` with no matching 03 `Port` / unknown port reference |
| E0410 | error | Unknown IC or invalid override (channel count mismatch with order) |
| W0420 | warn | IC refresh limit: `ic.frame_time(n_px) > 1/rate` (§15.4) |
| W0421 | warn | DMX output at > 44 Hz on a physical-DMX node (wasted, may cause flicker on some nodes) |
| W0422 | warn | Pixel count mismatch with discovered device (WLED `leds.count`, ArtPollReply) |
| W0423 | warn | NIC bandwidth: Σ bytes/s per interface > 70 % of link speed (from `NetSnapshot`) |
| W0424 | warn | Socket send buffer smaller than the largest burst (§11.3) |
| W0430 | warn | Pixels with no power zone while power limiting is enabled |
| W0431 | warn | PSU rated current < estimated full-white current × 0.5 (limiter will be very active) |
| E0432 | error | Invalid power-model value (non-finite or negative rating, derate, zone limit, port fuse `max_current_a`, global cap, policy floor, attack / release time): that PSU is estimate-only, that zone limit / fuse / cap is ignored, that time is 0 *(local refinement, M3 power limiter)* |
| E0433 | error | A zone names an unknown PSU (only the zone's own limit applies), or a port an unknown zone (its pixels are not limited) *(local refinement)* |
| W0434 | warn | More zones (> 4096), PSUs (> 1024) or port fuses (> 4096) than the limiter holds: the excess is estimated but not limited *(local refinement)* |
| W0435 | warn | An IC's current model exceeds the per-pixel fixed-point range (§6.3 notes): the estimate is clamped *(local refinement)* |
| W0436 | warn | `attack_ms > 0` while the plan limits something: limiting gains attack instantly (Invariant P1); the attack only smooths the advisory gains of estimate-only PSUs (§6.3 notes) *(local refinement)* |
| I0440 | info | Unused pixels in the PixelTable not mapped to any output |

### 4.8 Incremental behaviour

* `DevicePlan` is reused (same `Arc`) if its controller is not dirty and its `PatchController` is unchanged (incremental versioning per `PatchController`, ERRATA E4). M0 has no incremental compile: the plan is compiled once, in full, at load.
* The arena layout is recomputed (cheap prefix sums). If device regions only shift, `EncodedBuffers` capacity is unchanged when it still fits. Otherwise 01 §8.2 replacement buffers are sent via `ShowSwap`.
* `ColorProgram`s are deduplicated by `hash(profile, layout, IC)`. LUT building (4096×channels) is memoized across compiles.

---

## 5. Colour pipeline (`lux-color`)

### 5.1 Stage order (normative; refines spine §10, see SC-04-1)

| # | Stage | Domain | Purpose |
|---|---|---|---|
| 0 | Un-premultiply? **No** | — | Frame colour is premultiplied by coverage α. For output, a pixel's light *is* the premultiplied colour (composited over black). α is ignored. |
| 1 | Brightness | linear 709 | `c *= output · port · prop_brightness` (no master term: 05's master Frame arrives already scaled by `/master/intensity` and strobe-limited, ERRATA E8) |
| 2 | Look curve (optional) | linear 709 | per-channel or luminance-preserving power/contrast (§5.7); default identity |
| 3 | Calibration + white balance | 709 → device RGB (linear) | 3×3 matrix `M` (§5.3) |
| 4 | Gamut/over-range map | device RGB | negatives → desaturate toward luminance; > 1 → hue-preserving scale or knee (§5.4) |
| 5 | Explicit W merge + extraction | device RGB(+W_req) → emitters | §5.5; outputs up to 7 emitter intensities in [0,1] |
| 6 | Device response linearization | emitter → duty | per-channel 1D LUT (threshold, non-linearity); default identity |
| 7 | Safety caps | duty | per-channel max duty, per-pixel Σ duty cap (§6.6) |
| 8 | Power estimate (pass A ends) | duty | accumulate current per zone & class |
| 9 | Power limit (pass B starts) | duty | multiply by zone/class scale (§6) |
| 10 | Encode curve | duty → code (float) | identity, receiver-gamma compensation, or custom LUT (§5.7) |
| 11 | Dither + quantize | code → u8/u16 | temporal error diffusion when enabled (§5.8) |
| 12 | Order + pack | → wire bytes | layout slots, 16-bit MSB first, replicate |

§2.3's flow summary follows this table (ERRATA E16). Stage 6 runs *before* power estimation because current is proportional to duty, not to light. The encode curve runs *after* the limiter because it describes what the receiver does to our code values.

### 5.2 Compiled program

```rust
pub struct ColorProgram {
    pub m: [[f32; 3]; 3],                  // stage 3 (identity when native)
    pub gamut: GamutMode,
    pub look: LookRt,                      // None | Pow{g} | Lut1D(Box<[f32; 1024]>)
    pub extract: ExtractPlan,              // stage 5
    pub response: Option<Box<LutBank>>,    // stage 6: per emitter, 1024-entry f32 → duty
    pub caps: CapsRt,
    pub current_ma: [f32; 7],              // per emitter at duty 1 (from IC/port override, × leds_per_channel)
    pub quiescent_ma: f32,                 // per pixel at duty 0
    pub encode: EncodeRt,                  // Identity | Pow{inv_g} | Lut(Box<[u16; 4096]>) (16-bit code)
    pub depth: BitDepth,
    pub dither: DitherRt,                  // Off | Temporal{min_code, ...}
    pub n_emitters: u8,
    pub emitter_order: [Emitter; 7],       // emitter index → Emitter kind (for layout mapping)
}
```

All `Box`es are created on the Compiler thread and shared via `Arc<ColorProgram>`. The kernels read them only.

### 5.3 Calibration and white point

Internal space: **linear Rec.709/sRGB primaries, D65 white** (02 Frame). Chromaticities: R (0.640, 0.330), G (0.300, 0.600), B (0.150, 0.060), W D65 (0.3127, 0.3290).

```rust
pub enum Calibration {
    Native,                                          // M = I: device primaries assumed = 709 (max brightness, uncalibrated)
    Gains { r: f32, g: f32, b: f32 },                // diagonal white balance only
    Primaries { r: Xyy, g: Xyy, b: Xyy, w: Option<Xyy> /* W emitter */, ww: Option<Xyy>, cw: Option<Xyy>, a: Option<Xyy> },
    Matrix([[f32;3];3]),                             // expert / imported
}
pub struct Xyy { pub x: f32, pub y: f32, pub big_y: f32 }   // big_y: relative luminance at full duty
pub enum WhitePointSel { D65, Native, Cct(f32), Xy(f32, f32) }
```

Matrix construction for `Primaries` (compile time, f64):

```text
N_709  = rgb_to_xyz(primaries_709, white D65)                 // standard normalized primary matrix
N_dev  = [ col_r · Y_r , col_g · Y_g , col_b · Y_b ] where col_i = (x_i/y_i, 1, (1-x_i-y_i)/y_i)
          // device RGB (duty) → XYZ in absolute-relative luminance units
target_white_xyz = from WhitePointSel (D65 | CCT → xy via Planckian/daylight approx | Native = N_dev·(1,1,1))
// Chromatic adaptation: map 709's D65 white to target white with Bradford CAT
A = bradford(D65 → target_white)
M0 = inverse(N_dev) · A · N_709
// Normalize so that 709 white (1,1,1) maps to the brightest achievable device white:
s = 1 / max_component(M0 · (1,1,1))
M = s · M0
```

* **Gains** mode is `M = diag(g)/max(g)`, so a gain never exceeds 1 and duty is never boosted beyond full.
* **CCT → xy:** for 1667–25000 K use the Kim et al. (2002) cubic Planckian approximation. VERIFY coefficients from the primary source. For a "daylight" target, use the CIE daylight locus (4000–25000 K). Default: Planckian below 4000 K, daylight at or above it, blended linearly over 3500–4500 K to avoid a discontinuity.
* When the CCT parameter is modulated live, the per-frame matrix changes. The Compiler precomputes the matrix at **65 CCT nodes** (1800–12000 K, mired-spaced). Render interpolates the matrix linearly in mired (no matrix inversion on RT).

### 5.4 Gamut and over-range mapping

```rust
pub enum GamutMode {
    Clip,                    // clamp each channel to [0,1]: hue shifts on saturated/HDR content
    Preserve,                // default: negatives → desat toward Y; >1 → scale by 1/max
    Knee { start: f32 },     // like Preserve but soft-compress channels above `start` (0.8) before scaling
}
```

```text
fn preserve(c: Vec3) -> Vec3:
   y = dot(c, luma_dev)                       // device-space luminance weights from N_dev row 2
   mn = min(c)
   if mn < 0:                                 // out of device gamut (more saturated than primaries)
       if y <= 0: return 0
       t = y / (y - mn)                       // mix factor toward grey(y) so min == 0
       c = y + t * (c - y)
   mx = max(c)
   if mx > 1: c = c / mx                      // hue-preserving, loses brightness of HDR peaks
   return c
```

### 5.5 Explicit W merge and emitter extraction

**W contract (agrees with 02 §22.4, closes 02 Q9 as option (a)).** The Frame's W is an *explicit additive white request* in linear units, relative to the output's calibrated white. 04 computes:

* **RGB-only device:** `rgb += W_req · white_rgb`, where `white_rgb = M·(1,1,1)` (the calibrated white in device RGB).
* **Device with a W emitter (or WW/CW):** W_req goes to the white emitter(s) first, at the virtual white matching the target CCT. Any part beyond emitter capacity spills into RGB as `W_excess · white_rgb`. Extraction then runs on the RGB part.

```rust
pub struct ExtractionSettings {
    pub mode: ExtractMode,
    pub amount: f32,                   // 0..1, live-modulatable (/white_amount)
    pub order: SmallVec<[Emitter; 4]>, // greedy extraction order for extra emitters (default: W/WW+CW, then A, then Lime/Uv never auto)
}
pub enum ExtractMode {
    Off,               // extra emitters only from explicit W
    Accurate,          // default: calibrated-vector subtraction (colour-preserving)
    Boost,             // W = min(rgb) added, RGB kept (brighter, desaturated, not colour-accurate)
    Lut3d,             // M3+: precomputed 33³ NNLS solution (any emitter set), tetrahedral interp
}

pub enum ExtractPlan {
    Rgb,
    Greedy { steps: SmallVec<[ExtractStep; 4]>, amount_slot: Option<SlotId> },
    DualWhite { ww: Vec3, cw: Vec3, then: SmallVec<[ExtractStep; 2]> },
    Lut3d(Arc<Lut3d>),
}
pub struct ExtractStep { pub emitter: u8, pub vec: Vec3 /* emitter colour in device RGB units at duty 1 */, pub inv: Vec3 /* 1/vec or 0 */ }
```

The emitter vector `vec` is the device-RGB mixture that matches the extra emitter's chromaticity and luminance at full duty. It is computed from the measured `Xyy` via `inverse(N_dev)·XYZ(emitter)`. Uncalibrated defaults: W = (1,1,1); WW (2700 K-ish) = (1.0, 0.75, 0.45); CW (6500 K) = (0.95, 1.0, 1.0); Amber = (1.0, 0.55, 0.0). These are VERIFY placeholders and are labelled as uncalibrated in the UI.

**Accurate greedy (per step):**

```text
fn greedy(c: &mut Vec3, step, amount) -> f32:
   // max k such that c - k·vec >= 0, over channels where vec_i > 0
   k = min_i( c_i * step.inv_i )   over i with vec_i > 0
   k = clamp(k * amount, 0, 1)
   c -= k * step.vec
   return k
```

Property: `c_in == c_out + Σ k_e · vec_e` exactly (colour conservation) when not clamped by the duty limit. Tested (§17.3).

**Dual white (RGBWW / RGBCW):**

```text
fn dual_white(c: &mut Vec3, ww, cw, amount) -> (f32, f32):
   // choose the mix t ∈ [0,1] whose chromaticity best matches c's neutral component,
   // using the blue/red ratio as the CCT proxy (cheap, monotone between ww and cw)
   rb_c  = c.b / max(c.r, ε);  rb_ww = ww.b/ww.r;  rb_cw = cw.b/cw.r
   t = clamp((rb_c - rb_ww) / (rb_cw - rb_ww), 0, 1)
   v = lerp(ww, cw, t)                                      // virtual white vector
   k = min_i(c_i / v_i) * amount
   // capacity: k·(1-t) ≤ 1 and k·t ≤ 1
   k = min(k, 1/max(1-t, t))
   c -= k * v
   return (k*(1-t), k*t)
```

* **RGBAW:** the white step(s) first, then amber via greedy on the remainder.
* **Boost mode:** `w = min(r,g,b)·amount` added without subtraction (common "max brightness" mode in other software).
* **Lut3d** (M3+): the Compiler solves a non-negative least squares problem per lattice point (33³ = 35,937). The objective is to minimise colour error, then maximise brightness, with a small tie-break regularizer toward white emitters for CRI. It produces emitter duties. Runtime: tetrahedral interpolation (≈ 30 flops/pixel). This handles any emitter set (RGBAW+UV, RGB+Lime) uniformly.

### 5.6 Device response (stage 6)

`ResponseCurve = Identity | Threshold { min_duty: f32 } | Lut(per-emitter points)`. Example: many LEDs emit nothing below a few codes. `Threshold` maps (0, 1] linearly onto [min_duty, 1] and keeps 0 → 0, which avoids dead zones in slow fades. These are compiled into 1024-entry LUTs with linear interpolation.

### 5.7 Curves: look and encode

The design principle: **linear light in, linear duty out.** If our duty equals the receiver's PWM duty, emitted light is proportional to scene-linear values. No "gamma 2.2" is needed for correctness. Gamma-like curves exist for two other reasons, and are kept separate:

```rust
pub enum LookCurve {                 // stage 2, artistic, in linear light
    Identity,                        // default
    Gamma(f32),                      // c^g per channel (g>1 adds contrast). Preset "legacy 2.2" for porting xLights-style shows
    LumaGamma(f32),                  // applied to luminance, chroma-preserving
    Lut(Vec<f32>),
}
pub enum EncodeCurve {               // stage 10, describes the receiver
    Linear,                          // default: receiver writes our value straight to PWM
    ReceiverGamma(f32),              // receiver applies code^γ (e.g. WLED gamma in realtime enabled, FPP gamma, controller gamma):
                                     // we send code = duty^(1/γ) so that the receiver restores duty
    Lut(Vec<u16>),                   // measured/custom
}
```

* `ReceiverGamma` with 8-bit wire loses precision at low duty in a different way: codes are dense near zero, so the low end is *better* resolved. The quantization error is modelled in the dither stage on the code scale.
* The colour pass precomputes `EncodeRt::Lut` as a 4096-entry table from duty to a 16-bit code. 8-bit outputs take `code16 >> 8`, plus dither on the residual.
* VERIFY per receiver family which ones apply gamma to incoming realtime data by default (WLED: a setting for gamma correction on realtime/UDP data; Falcon/FPP: per-port gamma in controller config). The discovery UI proposes `EncodeCurve` from known defaults but never assumes silently (§13).

### 5.8 Temporal dithering

LED fades at 8-bit linear show visible steps: one code = 0.39 % duty, and at low levels each step is a large perceptual jump. Mitigations in order of preference: (1) a 16-bit IC/protocol path; (2) the receiver's own dithering (e.g. controllers that drive pixels at ≥ 400 Hz and dither internally); (3) our temporal dithering.

```rust
pub enum DitherSel { Auto, Off, On { min_hz: f32 } }
pub enum DitherRt { Off, Temporal { zero_hold: bool, max_err: f32 } }
```

* **Auto** enables dithering only if the device's send rate is ≥ **90 Hz** *and* the wire depth is 8-bit. At 40–60 Hz network rates, error-diffusion dithering produces visible flicker on low levels, so it stays off.
* Algorithm (per channel, state = f32 error ∈ (−0.5, 0.5] stored in `dither_state`, preallocated and carried across epochs by `(DeviceKey, channel)`):

```text
x = code_f * 255.0 + err            // code_f ∈ [0,1] after encode curve
q = clamp(round(x), 0, 255)
if zero_hold && code_f == 0: q = 0; err = 0      // blacks stay black (no sparkle)
else: err = clamp(x - q, -0.5, 0.5)
emit q
```

* An optional `min_code` stops dithering below code 1 (some chips flicker visibly when toggling 0↔1).
* Dither state resets to 0 on blackout release, plan change for that device, or a > 3-period gap.

### 5.9 Bit depth and 16-bit output

* `BitDepthSel::Auto` uses the IC's native depth (UCS8903/8904, SM16825, WS2816, HD108 → 16). On DMX-like protocols 16-bit channels are two slots, MSB first (coarse, fine). DDP uses its 16-bit data type (§8.3b).
* A 16-bit IC on an 8-bit-only path is a compile warning, and the pipeline sends `code16 >> 8` into the low/high slots per the controller's expectation (`IcOverride::wire_depth`).
* Internal precision: f32 throughout. The encode LUT outputs 16-bit codes, so 16-bit outputs are exact to within LUT interpolation (4096 points with linear interpolation; max error < 0.5 LSB16 for smooth curves, VERIFY numerically in tests).
* *Implementation notes (M3, GPU colour path branch):* the depth of a port resolves as `port.bit_depth`, else the colour profile's `bit_depth`, else the IC's native depth. 16-bit codes are computed directly (`⌊code · 65535 + 0.5⌋`, no LUT: `EncodeCurve::Lut` is still rejected) and written MSB first on every protocol; a `Fixed(v)` wire slot sends `v · 257` (0xVVVV, so 8-bit fixed levels keep their meaning). DDP `Auto` uses the 16-bit element size when every port of the device is 16-bit, else 8 bits.

### 5.10 Kernels

**CPU (default M0–M2, and always on the CPU backend).** Two passes over segments, chunked into 4096-pixel tasks on the render pool. Each task writes disjoint duty scratch ranges and its own zone partial sums (`[f32; MAX_ZONES_PER_TASK]` on a fixed-size stack, spilled into a preallocated per-task row). The reduce step is a fixed-order sum, so results are deterministic regardless of thread scheduling. SIMD: 8-lane `wide::f32x8` over SoA planes (02's CPU Frame layout). Pass B packs scalar per pixel, since byte layout is irregular.

**GPU (M3+, when the GPU backend is active and pixels > `color.gpu_threshold` = 20k).** Pass A runs as a compute kernel over segments. Zone sums use workgroup reduction, then `atomicAdd` on fixed-point u32 (mA × 16) in a storage buffer. Pass B runs as a compute kernel; each invocation handles one pixel and writes bytes with `atomicOr` into a zero-cleared u32 arena. That is deterministic, because the bit ranges are disjoint. The limiter update between passes needs the zone sums. To avoid a GPU→CPU round trip mid-frame, the GPU path runs the limiter **on the GPU** (a single-workgroup kernel with the same math as §6.3; limiter state lives in a storage buffer). The arena is read back through 01 §8.4 staging (+1–2 frames latency). **Epoch consistency (ERRATA E7, 01 S2):** Render tracks in-flight readbacks in a fixed ring, each tagged with the producing epoch and a clone of that epoch's `Arc<CompiledShow>`, and publishes a `FrameOut` only when its bytes are mapped, carrying *that* epoch and Arc. A `FrameOut` therefore never pairs the new epoch's show/plan with bytes encoded in the old epoch's layout, even across a swap. The readback latency is part of the input-to-photon budget (01 SC-11, §4.5). On the GPU backend the CPU colour path below the threshold downloads the master through the same ring at the same latency, so the GPU colour path adds no latency there.

Below the threshold on the GPU backend, Render reads back the linear Frame (8 B/px) and runs the CPU kernels. This is simpler and matches CPU semantics bit for bit.

**Parity:** the CPU and GPU kernels must produce identical bytes for 8-bit outputs. Small float differences are absorbed by quantization, except at rounding edges. The tolerance test allows ±1 code on ≤ 0.1 % of channels.

*Implementation notes (M3 GPU colour path; resolves the open points of this section):*

* **Threshold.** `pixels` is the number of pixels the colour pass encodes (Σ segment pixels of the output plan), decided per epoch on the Compiler thread. `color.gpu_threshold` defaults to 20 000 and is set with `LUX_COLOR_GPU_THRESHOLD` (`max` keeps the CPU colour pass everywhere, `0` uses the GPU path for every GPU epoch). Below it, and on the CPU backend, nothing changes. (It was 200 000 until the macOS CI runner showed the CPU pass costing 2.75 ms p50 / 5.4 ms p99 at 100 k encoded pixels, most of that rig's tick. The GPU path costs about 0.02 ms of CPU there, and on the GPU backend it adds no latency. Below 20 000 the CPU pass costs about 0.5 ms or less.)
* **Kernels** (`lux_color::gpu`, WGSL `color.wgsl`; host side `lux_engine::gpu_color`): one module, three entry points — `pass_a` (only when the plan limits power), `limiter` (one workgroup) and `pass_b` — recorded after the mixer into the tick's single command buffer. Workgroups of 256 invocations each handle 256 consecutive pixels of the flattened segment list. Pass B recomputes the duties instead of storing them between passes (no per-pixel scratch).
* **Arena initialisation.** Instead of a zero-cleared arena, each frame starts from a copy of a per-epoch *template*: the black templates of every device with every byte pass B writes cleared. Pass B ORs whole bytes into it (`atomicOr` per u32 word). The published arena is therefore byte-identical to the CPU's, gaps and headers included.
* **Fixed point.** The per-pixel current is quantized as `⌈Σ duty · mA · 16⌉` (unit 1/16 mA, at most 65 535 per pixel, W0435) on both paths, and zone/class sums are exact 64-bit integers (on the GPU two u32 words with an explicit carry). The limiter therefore sees identical inputs on both paths, not just inputs within float tolerance.
* **Limiter state.** The GPU gains live in a storage buffer. The CPU limiter state (carried across epochs by zone id, see §6.3 notes) is uploaded when the GPU path starts encoding, and the gains read back with every arena become the CPU state while the GPU arena is presented, so either path can take over mid-release.
* **When the CPU colour pass runs anyway.** A plan whose wire layout has more than 16 slots, whose segments share bytes (the CPU's overwrite order cannot be expressed with `atomicOr`), or that the device rejects, keeps the CPU colour pass for the epoch (info `I01-GPU-FALLBACK`). Render overlays (test patterns, identify) are applied to the master planes, so while one is active the master is downloaded and the CPU colour pass encodes it.
* **Downloads.** While the GPU arena is presented the master frame (8 B/px + f16 unpack) is not downloaded, unless the master preview has subscribers or the render is offline. When the source switches (overlay on/off), downloads of the new source start while the old one keeps being downloaded and presented until the first new frame arrives; each restart bumps a readback tag, so a download older than the frames presented meanwhile is never presented. Backpressure (01 §8.4) counts only the rings in use.
* **Epoch consistency.** Readback rings belong to the epoch's GPU half, so a ring never holds another epoch's bytes. Across a swap, the new epoch presents the previous epoch's newest arena — published with the previous `OutputPlan` and epoch — until its own first download completes (the master is inherited the same way on the CPU colour path).
* **Portability.** The kernels never index function-local vectors or arrays with a runtime index; the limiter's 8 classes are addressed by constant components only. FXC, the HLSL compiler D3D12 uses without `dxcompiler.dll`, cannot address such memory: it would have to unroll the loop and fails, so Windows would fall back to the CPU. Dynamic indices go only into storage, uniform or workgroup memory. `lux-color/tests/shader_portability.rs` enforces this on the naga IR and translates every entry point to HLSL (SM 5.1), MSL and SPIR-V.
* **Measured parity (lavapipe).** The parity suite `lux-engine/tests/gpu_color_parity.rs` (every layout, depth, profile and limiter configuration, about 118 k channel comparisons) finds no differing code and bit-identical limiter gains; 16-bit channels use the same ±1 code (16-bit) tolerance. Timings: `docs/dev/PERF.md` (GPU colour path).

### 5.11 Per-frame inputs read by the colour pass

| Input | Source | Read how |
|---|---|---|
| Master Frame | 05 mixer output, already `/master/intensity`-scaled and strobe-limited (ERRATA E8) | Render-local buffer |
| Output/port brightness, CCT, white amount, PSU limits | slots (`ParamTable`) | `RtState.slots[slot]` (resolved by the Compiler into `ColorProgram` slot ids) |
| `ChannelValues` (DMX attributes of `ChannelTable` entries) | Render step 7, evaluated next to the colour pass (03 §11.4) | copied into `DmxSlot::Attr` bytes in pass B |
| Limiter state, dither state | Render `StateStore` objects (01 §7.6 indexed array) keyed `StateKey{instance, node: 0, slot: 0 limiter / 1 dither, signature: zone/channel-layout hash}`, with `instance` = a reserved `GraphInstanceId` hashed from `("output", DeviceKey)` (Q-04-16) | carried across epochs only through 01 §7.6: `StatePlan` carry pairs, fresh objects built by the Compiler and moved in `ShowSwap`, retired objects dropped by the Graveyard |

---

## 6. Power estimation and limiting; safety limits

### 6.1 Model

```rust
pub struct Psu {
    pub id: PsuId, pub name: String,
    pub voltage_v: f32,
    pub rated_a: f32,
    pub derate: f32,                    // default 0.8 → usable = rated·derate
    pub policy: Option<LimitPolicy>,    // else PowerModel.policy_default
    pub enabled: bool,                  // when false: estimate only, no limiting
}
pub struct InjectionZone {
    pub id: InjectionZoneId, pub name: String,
    pub psu: PsuId,
    pub max_a: Option<f32>,             // fuse / wire rating for this injection point
}
pub enum LimitPolicy {
    Proportional,                       // scale all pixels in the zone/PSU uniformly
    Priority { floor: f32 },            // reduce lowest class first, each class down to `floor` (e.g. 0.2), then the next
}
```

Pixel → zone: `PortOutput.zone`, or per-segment zone ranges from 03's port pixel-range-to-injection mapping (M3: a port can have several injection points along its length).

### 6.2 Current estimate

Per pixel (in pass A):

```
I_px = quiescent_ma + Σ_e duty_e · current_ma[e]
current_ma[e] = ic.ma_per_channel[e] · leds_per_channel · group_factor   (port override replaces ic value)
```

* `ma_per_channel` is per IC/strip family (e.g. WS2812B 5 V ≈ 12–20 mA per colour; VERIFY per strip). `leds_per_channel` covers 12 V "1 IC drives 3 LEDs in series": the current is the same as one LED string, so the factor is 1, but voltage differs. Power (W) = V·I is reported with the PSU voltage.
* APA102/HD107S global brightness (5-bit) scales current. We always send global = 31 unless `IcOverride::global_brightness` is set; the model multiplies by `gb/31` (APA102: PWM-based global). SK9822 uses a current-based global; the same model applies.
* Zone sum `I_z = Σ I_px`. PSU sum `I_p = Σ_{z∈p} I_z`.

The estimate is an *upper-bound-leaning model*. Calibration: a "measure" wizard (M3, 07) lights each port at full white, the user enters the measured amps, and `ma_per_channel` is scaled. The limiter targets `limit = rated · derate`.

### 6.3 Limiter algorithm

Per frame, on the Render thread (CPU) or in the GPU single-workgroup kernel:

```text
inputs: I_z[class] sums per zone per class (classes 0..7), Iq_z (quiescent part, not limitable)
state:  g_z[class] (previous gains, init 1), dt
for each zone z:
    target scales t_z[class] via policy:
      limit_z = min(zone.max_a, psu_share?)  // zone own limit only here
      t = solve(policy, I_z, Iq_z, limit_z)
for each psu p:
    I_p' = Σ_z (Iq_z + Σ_c t_z[c] · I_z[c])
    if I_p' > limit_p:
        apply the same policy at PSU level on top: t_z[c] *= psu_scale(...)
global cap: if Σ_p I_p' > global_cap → uniform scale across all
smoothing:
    for each (z,c):
        if t < g: g = t                                     // instant attack (safety: never over limit)
        else:     g = min(t, g + (1 - g_min) * dt / release_s)  // linear release
publish g into the scale table used by pass B; meters ← (I_est, I_limited, g_min per psu)
```

```text
fn solve(Proportional, I[c], Iq, L): 
    Iv = Σ I[c]; if Iq + Iv <= L: return 1
    s = max(0, (L - Iq) / Iv); return s for all c
fn solve(Priority{floor}, I[c], Iq, L):
    excess = Iq + Σ I[c] - L; if excess <= 0: return 1 for all
    t[c] = 1
    for c in 0..8 (lowest priority first):
        reducible = I[c] * (1 - floor)
        cut = min(excess, reducible)
        t[c] = 1 - cut / I[c]; excess -= cut
        if excess <= 0: break
    if excess > 0:  // floors not enough → proportional on the remainder over all classes
        s = (L - Iq) / Σ t[c]·I[c]; t[c] *= max(0, s)
    return t
```

**Invariant P1:** after limiting, `estimate(frame) ≤ limit` for every enabled PSU and zone, in the same frame (instant attack, no look-behind). Proven by property tests (§17.3). With the GPU path, P1 also holds because the limiter runs before pass B in the same submission.

**Invariant P2:** the limiter only scales duties down (gain ∈ [0,1]). It never changes hue: all channels of a pixel get the same scale.

Smoothing prevents "pumping" on strobing content: release is linear over `release_ms` (default 500 ms) and attack is 0 ms. An optional `attack_ms > 0` is offered only for estimate-only PSUs, where it is not a safety function.

*Implementation notes (M3, CPU and GPU limiter):*

* Release is `g = min(t, g + dt / release_s)` (a full release from 0 to 1 takes `release_ms`). `solve` returns 1 when there is no variable current.
* **Hierarchy:** port fuse → zone → PSU → global cap. A port with `PortOutput.max_current_a` is a *fuse*: its pixels are summed on their own (current `I_f`, quiescent `Iq_f`) and the fuse stage scales them proportionally to `max_current_a` (`t_f = solve(Proportional, I_f, Iq_f, L_f)`; a port carries one priority class, so the zone's policy has nothing to choose between). The zone stage then sees the fuse-limited currents (`I'_zc = U_zc + Σ_f t_f · I_f`, `U` the unfused pixels of the zone), applies the zone limit `max_a` with the zone's PSU policy, then the PSU stage runs over the zone-limited currents of the PSU's zones, then the global cap as a uniform scale over the enabled PSUs (summed in PSU order). A pixel's gain is its zone-class gain times its fuse gain. A fused port without a zone is limited by its fuse (and nothing else: it is not part of a PSU). Fuses are keyed by `(controller, port)` and carry their gains across epochs like zones; an invalid fuse current is E0432 (ignored), more than 4096 fuses W0434. P1 holds per fuse: `Iq_f + t_f · I_f ≤ max_current_a` whenever the quiescent current alone fits.
* A zone of a disabled PSU is estimate-only; a zone naming an unknown PSU gets its own limit only (E0433); an invalid PSU value makes that PSU estimate-only (E0432). Classes are `PortOutput.priority_class` clamped to 0..7.
* **Estimate-only PSUs and `attack_ms` (interpretation of "attack is offered only for estimate-only PSUs, where it is not a safety function" next to "estimate only, no limiting").** The zones of an estimate-only PSU, and the fuses under them, get *advisory* gains: the same fuse → zone → PSU computation (they do not count towards the global cap), smoothed with a linear attack `g = max(t, g − dt / attack_s)` (instant when `attack_ms = 0`) and the usual release. Advisory gains are **never applied** to the output (no limiting, §6.1); they feed the meters (`gain_min`) and the `PowerLimiting` health check, so a designer sees what the PSU would do without the flicker of an instant attack. Every applied gain (enabled PSUs, their zones and fuses, unzoned fuses) attacks instantly whatever `attack_ms` says, so P1 is unaffected; when `attack_ms > 0` and the plan limits anything, the compiler reports **W0436** (the attack is ignored there). P2 holds for advisory gains too (they are in `[0, 1]`).
* Limiter state is carried across epochs by zone id and fuse key (zones are sorted by id, fuses by key; one that disappears drops its gains, a new one starts at 1), not through the `StateStore` objects of §5.11 (local refinement of Q-04-16: the state is Render-owned and preallocated for 4096 zones and 4096 fuses).
* The GPU limiter keeps the same cells (`zone · 8 + class`, then the fuses) and copies the frame's sums after the gains in its state buffer; both are read back with the arena through the fixed-latency readback ring (no blocking map), and the CPU limiter state adopts them while that arena is presented, so the meters (§6.5) are computed from the same sums and gains on both paths.

### 6.4 Where in the frame

The limiter scale multiplies duty **before** the encode curve (stage 9). If the receiver applies gamma (ReceiverGamma), our code compensation makes the receiver's duty equal ours, so the current model stays valid.

### 6.5 Meters and readback

`MeterBlock.power: [PsuMeter; N]` (01 Readback): `{ psu, est_a, out_a, gain_min, limiting: bool, est_w }` at 30 Hz. Metric `lux_power_estimate_amps{psu}`. A sustained limiting state (> 5 s at gain < 0.7) raises a `HealthIssue::PowerLimiting{psu}` warning so the designer can fix content or add supplies.

*Implementation notes (M3):*

* One `PsuMeter` per plan PSU in document order, filled by Render into the readback buffer every frame from the limiter's sums and gains (no allocation; preallocated for 1024 PSUs) and published at the readback rate (≤ 30 Hz) as `MetersMsg.power` on the `meters` topic. `est_a` sums the PSU's zones' quiescent and variable currents (fused ports included) before limiting, `out_a` after the applied gains, `est_w = est_a · voltage_v`, `gain_min` is the smallest zone-class or fuse gain of the PSU, `limiting = enabled ∧ gain_min < 1`. For an estimate-only PSU, `out_a = est_a`, `limiting` is false and `gain_min` is the advisory gain (§6.3 notes). Unzoned fused ports belong to no PSU and are not metered.
* `lux_power_estimate_amps{psu="<id>"}` is a gauge of `est_a` from the newest readback on `/metrics`.
* **Hysteresis (local refinement):** Control raises `PowerLimiting{psu, since_ms}` when a PSU's `gain_min` stays below 0.7 for more than 5 s (estimate-only PSUs too: the advisory gain), and clears it once `gain_min` has stayed at or above 0.8 for 2 s; between 0.7 and 0.8 the state holds. The issue is a warning: it is listed in `engine.status.health_issues` and `health.issues` and does not change `HealthStatus`.

### 6.6 Safety caps (stage 7)

```rust
pub struct SafetyCaps {
    pub max_duty: [f32; 7],          // per emitter (e.g. W ≤ 0.8 for thermal), default 1
    pub max_pixel_sum: Option<f32>,  // Σ duty per pixel (e.g. 2.0 on RGBW = no full-white-on-all), scales pixel
    pub identify_max: f32,           // brightness of identify/test patterns, [0, 1] (default 1.0 = 100 %)
}
```

* `identify_max` defaults to **1.0 (100 %)**: the user does not want brightness caps, so identify and test patterns run at full brightness unless the user lowers the value (still adjustable in `[0, 1]`). It is always serialized, so a project that saved another value (e.g. the earlier default 0.25) keeps it. The `FullWhite` hold-to-confirm with estimated amps (§10.8.1, 07 R10) is a power check and is unaffected.
* Caps are applied as pixel-uniform scaling (hue-preserving), except `max_duty`, which clamps per channel.
* Caps cannot be overridden by modulation. They are document-only values (non-modulatable params).
* Flash/strobe limiting is **05**'s strobe limiter, applied to the master Frame before the colour pipeline (SC-05-9). 04 has no limiter-multiplier input (ERRATA E8); 04 owns only per-output brightness, safety caps and power limiting.
* Editing `SafetyCaps` or the `PowerModel` requires the `safety.config` permission (never grantable to agents; SC-08-1, ERRATA E22).

---

## 7. Encoded buffers and the Render → Output handoff

### 7.1 `EncodedBuffers` (01 `FrameOut.encoded`)

```rust
pub struct EncodedBuffers {
    pub arena: AlignedBytes,               // len = plan.arena_bytes, 64-B aligned device regions
    pub plan_epoch: Epoch,                 // epoch whose plan layout produced these bytes; equals FrameOut.epoch (01 S2, ERRATA E7)
    pub written: FixedBitSet,              // per device: written this frame (devices with no pixels are static black)
    pub device_flags: Box<[DevFrameFlags]>,// e.g. ALL_BLACK (fast path), LIMITED (power limiting active)
}
```

* Three instances live in the triple buffer (01 C7). Capacity follows 01 §8.2: when the plan's `arena_bytes` exceeds capacity, three replacement buffers arrive in the `ShowSwap`.
* When a new arena is installed, Render copies each device's black template into it once (gaps stay correct forever, since pass B writes only segment bytes).
* `ALL_BLACK` is set when every duty in the device is 0. Output can then skip change detection and use the black template directly (cheap keep-alive path).

### 7.2 Latch semantics

At its frame job, a device takes a consistent snapshot of its payload:

```text
fn latch(dev):
   fo = frame_bus.latest()            // read once per Output wake, shared by all devices due in the wake
   // maybe_install_pending(fo.epoch) already ran for this wake (§10.2): the pending package is
   // activated exactly when fo.epoch == pending.epoch (ERRATA E7), so pkg.epoch == fo.epoch here
   if fo.epoch != pkg.epoch:          // frame from an epoch with no package yet (should not happen: InstallPlan precedes ShowSwap)
        hold (send previous latch); count `epoch_mismatch`; return
   src = &fo.encoded.arena[dev.payload]   // layout from pkg (== fo.show.output_plan, used for lookups only)
   if overrides.blackout || !armed_dev: memcpy(dev.latch, dev.black)
   else: memcpy(dev.latch, src)       // ≤ payload size; 1M px RGB ≈ 3 MB/frame → ~180 MB/s at 60 Hz
   apply passthrough merge (§14) in place
   if dim < 1: apply dim LUT in place (§10.5)
   dev.latched_frame = fo.frame
```

The copy decouples packet spreading (which may span several ms) from the triple buffer slot, which Render recycles. It also gives Output a mutable buffer for merge and dim, and keeps iovecs valid during a whole `sendmmsg` batch. The copy cost is measured in the benchmarks; a zero-copy ring is an M6 option (Q-04-3).

### 7.3 Frame flags

| `FrameFlags` (01) | Output reaction |
|---|---|
| `LATE` | send anyway (it is the latest) and count it |
| `DEGRADED` | send, health issue to Control |
| `BLACK` | use black templates (fast path) |
| `FROZEN` | n/a (freeze is an override; Output simply doesn't re-latch) |

### 7.4 Black templates

`BlackTemplateSel = Zero | FromFixtures | Custom(Vec<(u32 ch, u8)>)`. For pixel outputs it is all zeros. For DMX fixtures (03 `PatchSegment::Dmx` slot layouts and `ChannelTable` defaults) it is each channel's *safe* value: dimmer 0, shutter closed, inverted dimmers at 255, pan/tilt hold their last value (M6: "hold" channels copy from the last latch instead of the template, so movers don't swing on blackout). Built at compile time; immutable on RT.

---

## 8. Protocol encoders (byte level)

### 8.1 Encoder framework

Static dispatch through an enum. No trait objects on RT (no reason to need them, and the closed set allows `match` inlining).

```rust
pub enum EncoderKind {
    ArtNet(ArtNetCfg), Sacn(SacnCfg), Ddp(DdpCfg), KinetV1(KinetCfg), KinetV2(KinetCfg),
    Tpm2Net(Tpm2NetCfg), Opc(OpcCfg), WledUdp(WledCfg),
    SerialTpm2(SerialCfg), Adalight(SerialCfg), EnttecPro(SerialCfg), OpenDmx(SerialCfg),
}

impl EncoderKind {
    /// Compile time (Compiler thread): header templates and the packet list for a payload layout.
    pub fn build_packets(&self, layout: &PayloadLayout, out: &mut PacketBuild) -> Result<(), Diagnostic>;
    /// RT (Output): patch per-send fields into the device's mutable header copy.
    #[inline] pub fn patch(&self, hdr: &mut [u8], pkt: &PacketPlan, seq: &mut SeqState, frame: &FrameCtx);
    /// RT: build a sync packet for a sync group (ArtSync / E1.31 sync), or None.
    pub fn sync_template(&self) -> Option<SyncKind>;
    pub fn address_space(&self) -> AddressSpace;
    pub fn protocol_max_hz(&self) -> f32;
}

pub struct SeqState { pub per_slot: Box<[u8]> /* preallocated per seq_slot */ }
pub struct FrameCtx { pub frame: FrameIndex, pub now: MonoNs, pub last_of_frame: bool, pub terminating: bool }
```

Each device owns a mutable copy of its header templates (Output-side, in the `OutputRtPackage`). `patch` writes only a few bytes: the sequence number and flags, plus length fields where they vary (they never vary per frame; lengths are fixed by the plan).

### 8.2 Art-Net 4

Primary source: Artistic Licence "Art-Net 4 Specification" (Art-Net 4, ProtVer 14). UDP port **6454 (0x1936)** for source and destination. VERIFY whether any target receivers require source port 6454. We bind 6454 on each interface anyway (§11), so it is satisfied.

Common header: `ID[8] = "Art-Net\0"` (0x41 0x72 0x74 0x2D 0x4E 0x65 0x74 0x00). `OpCode` is u16 **LE**. `ProtVerHi=0, ProtVerLo=14` (**BE** u16 = 14) in most packets.

#### 8.2.1 Port-Address (15-bit)

```
Port-Address = Net(7 bits) << 8 | Sub-Net(4 bits) << 4 | Universe(4 bits)      ; 0..=32767
ArtDmx.SubUni = Port-Address & 0xFF     (Sub-Net << 4 | Universe)
ArtDmx.Net    = (Port-Address >> 8) & 0x7F
```

Our `start_universe` for Art-Net *is* the 15-bit port-address (0-based). The UI also shows the Net:Sub:Uni triple. Note that universe 0 is legal in Art-Net (unlike sACN). Some controllers present Art-Net universes as 1-based in their UI; this is a display concern only (Q-04-8).

#### 8.2.2 ArtDmx (OpCode 0x5000)

| Off | Size | Field | Value / notes |
|---|---|---|---|
| 0 | 8 | ID | "Art-Net\0" |
| 8 | 2 | OpCode | 0x5000 **LE** → bytes `00 50` |
| 10 | 1 | ProtVerHi | 0 |
| 11 | 1 | ProtVerLo | 14 |
| 12 | 1 | Sequence | 0 = disabled; else 1..=255, wraps 255→1 (skips 0) |
| 13 | 1 | Physical | informational input port; we send 0 |
| 14 | 1 | SubUni | low byte of port-address |
| 15 | 1 | Net | high 7 bits of port-address |
| 16 | 2 | Length | **BE**, 2..=512, **must be even** |
| 18 | n | Data | DMX slot 1..n (no start code; start code is implicitly 0) |

* Header 18 bytes. A full universe is 530 bytes.
* Odd channel counts are padded to even with a zero byte (plan compile rounds payload length up).
* Sequence: one counter **per (device, port-address)** (`seq_slot` per universe). It increments per transmitted packet of that universe, including keep-alive repeats.
* Transmission: unicast to the node IP is the default. Art-Net 4 strongly discourages broadcasting ArtDmx (VERIFY the exact normative wording: "should not be broadcast" vs. limits). `DirectedBroadcast` is offered with a warning for legacy nodes.
* Keep-alive: Art-Net nodes typically hold the last data. The spec recommends retransmission at least every ~4 s for unchanged data (VERIFY). Our default is to send continuously at the device rate. In `ChangeOnly` keep-alive mode: resend unchanged universes every 1 s (more conservative than required).

#### 8.2.3 ArtSync (OpCode 0x5200)

| Off | Size | Field | Value |
|---|---|---|---|
| 0 | 8 | ID | "Art-Net\0" |
| 8 | 2 | OpCode | 0x5200 LE → `00 52` |
| 10 | 1 | ProtVerHi | 0 |
| 11 | 1 | ProtVerLo | 14 |
| 12 | 1 | Aux1 | 0 |
| 13 | 1 | Aux2 | 0 |

* 14 bytes. Sent **once per frame per sync group** after all ArtDmx of the group have been transmitted (§10.4).
* Semantics (VERIFY against spec text): a node that receives ArtSync enters synchronous mode and outputs buffered ArtDmx data on each ArtSync. It reverts to immediate mode if no ArtSync arrives for ~4 s. Nodes ignore ArtSync from an IP other than the one sending them ArtDmx, and ignore ArtSync while merging.
* Destination: Art-Net 4 describes ArtSync as broadcast (VERIFY: directed broadcast for the interface's subnet vs. limited broadcast). Our default is a directed broadcast on the sync group's interface. Option: unicast to each device in the group (one packet per device; useful on networks that filter broadcast).
* A sync group is per interface by default: all Art-Net devices on that NIC with `sync: true`.

#### 8.2.4 ArtPoll (OpCode 0x2000)

Art-Net 4 layout (VERIFY targeted-mode fields; older nodes accept the first 14 bytes):

| Off | Size | Field | Our value |
|---|---|---|---|
| 0 | 8 | ID | "Art-Net\0" |
| 8 | 2 | OpCode | 0x2000 LE |
| 10 | 2 | ProtVer | 0, 14 |
| 12 | 1 | Flags | bit1 = 1 (send ArtPollReply on change); bit2 = 0 (no diagnostics); bit5 = 0 (targeted mode off) |
| 13 | 1 | DiagPriority | 0x10 (low); unused when diagnostics are off |
| 14 | 2 | TargetPortAddressTop | **BE**; 0 (targeted mode off) |
| 16 | 2 | TargetPortAddressBottom | **BE**; 0 |
| 18 | 2 | EstaMan | **BE**? VERIFY byte order; our ESTA code or 0x0000 (VERIFY whether LuxGraph should register an ESTA manufacturer ID; until then use 0x7FF0–0x7FFF prototype range per ESTA guidance, VERIFY) |
| 20 | 2 | Oem | 0x00FF ("OemUnknown", VERIFY) |

* We send 22 bytes. Destination: the directed broadcast of each enabled interface (e.g. 2.255.255.255 on a 2.x/8 network; else the subnet broadcast), port 6454. Interval: **2.5 s** (Art-Net 4 suggests controllers poll every 2.5–3 s; VERIFY), as a periodic job on Output (§10.6).
* Replies are received on IO (§13.2).

#### 8.2.5 ArtPollReply (OpCode 0x2100) — decoded (IO)

| Off | Size | Field | Notes |
|---|---|---|---|
| 0 | 8 | ID | |
| 8 | 2 | OpCode | 0x2100 LE |
| 10 | 4 | IP Address | node IP |
| 14 | 2 | Port | 0x1936 **LE** |
| 16 | 2 | VersInfo | Hi, Lo (firmware) |
| 18 | 1 | NetSwitch | bits 14–8 of the port-address |
| 19 | 1 | SubSwitch | bits 7–4 |
| 20 | 2 | Oem | Hi, Lo |
| 22 | 1 | UbeaVersion | |
| 23 | 1 | Status1 | indicator state, port-address authority, RDM capable, boot mode |
| 24 | 2 | EstaMan | **Lo, Hi** (LE order in this packet, VERIFY) |
| 26 | 18 | PortName | NUL-terminated |
| 44 | 64 | LongName | NUL-terminated |
| 108 | 64 | NodeReport | "#xxxx [yyyy] text" |
| 172 | 2 | NumPorts | Hi, Lo (max 4 per bind index) |
| 174 | 4 | PortTypes[4] | bit7 output capable, bit6 input capable, bits 5–0 protocol (0 = DMX512, 5 = Art-Net, …; VERIFY table) |
| 178 | 4 | GoodInput[4] | |
| 182 | 4 | GoodOutputA[4] | bit7 data being output; bit3 merge LTP; bit0 sACN output (VERIFY bit meanings) |
| 186 | 4 | SwIn[4] | low nibble universe of input ports |
| 190 | 4 | SwOut[4] | low nibble universe of output ports |
| 194 | 1 | AcnPriority | (was SwVideo) |
| 195 | 1 | SwMacro | |
| 196 | 1 | SwRemote | |
| 197 | 3 | Spare | |
| 200 | 1 | Style | 0x00 StNode, 0x01 StController, … |
| 201 | 6 | MAC | Hi first |
| 207 | 4 | BindIp | root device IP for multi-bind nodes |
| 211 | 1 | BindIndex | 1 = root; >1 additional port groups |
| 212 | 1 | Status2 | bit3 = supports 15-bit port-address; bit2 DHCP capable; bit1 DHCP used; bit0 web config; bit4 sACN capable; bit5 squawking; bit6 output style switch; bit7 RDM control (VERIFY) |
| 213 | 4 | GoodOutputB[4] | (VERIFY) |
| 217 | 1 | Status3 | failsafe state, etc. (VERIFY) |
| 218 | 6 | DefaultRespUID | RDM |
| 224 | 2 | User | Hi, Lo |
| 226 | 2 | RefreshRate | Hi, Lo (max refresh Hz; 0 = 44) (VERIFY) |
| 228 | 11 | Filler | |

* Total **239** bytes. The decoder must accept shorter legacy replies (≥ 207 bytes) and treat missing fields as unknown. It must never index past the received length (fuzzed, §17.5).
* Output port-address of port i = `(NetSwitch & 0x7F) << 8 | (SubSwitch & 0x0F) << 4 | (SwOut[i] & 0x0F)`.
* Multi-bind nodes (BindIndex > 1, same BindIp/MAC) are merged into one discovered device with up to 4×N ports.

### 8.3 sACN — ANSI E1.31-2018 (Streaming ACN)

UDP port **5568**. Multicast group for universe U (1..=63999): **239.255.(U >> 8).(U & 0xFF)**. IPv6: `FF18::83:00:{hi}:{lo}` (VERIFY exact form; IPv6 is M6). Multicast TTL default 1 (configurable), loopback off unless a local virtual receiver is enabled.

#### 8.3.1 E1.31 Data Packet (full universe = 638 bytes)

Flags & Length fields are `0x7000 | length`, **BE**, where length is the PDU length in bytes counted from the start of that Flags&Length field to the end of the packet. Below, n is the DMX data slot count, excluding the start code:

| Off | Size | Field | Value |
|---|---|---|---|
| **Root layer** |||
| 0 | 2 | Preamble Size | 0x0010 |
| 2 | 2 | Post-amble Size | 0x0000 |
| 4 | 12 | ACN Packet Identifier | 41 53 43 2D 45 31 2E 31 37 00 00 00 ("ASC-E1.17\0\0\0") |
| 16 | 2 | Flags & Length | 0x7000 \| (110 + n) (for n=512: 0x726E = 622) |
| 18 | 4 | Vector | VECTOR_ROOT_E131_DATA = 0x00000004 |
| 22 | 16 | CID | sender UUID (RFC 4122 bytes, network order) |
| **Framing layer** |||
| 38 | 2 | Flags & Length | 0x7000 \| (88 + n) (n=512: 0x7258 = 600) |
| 40 | 4 | Vector | VECTOR_E131_DATA_PACKET = 0x00000002 |
| 44 | 64 | Source Name | UTF-8, NUL-terminated, NUL-padded |
| 108 | 1 | Priority | 0..=200, default 100 |
| 109 | 2 | Synchronization Address | universe of sync packets; 0 = not synchronized |
| 111 | 1 | Sequence Number | per universe, wraps 255→0 |
| 112 | 1 | Options | bit7 Preview_Data; bit6 Stream_Terminated; bit5 Force_Synchronization |
| 113 | 2 | Universe | 1..=63999 |
| **DMP layer** |||
| 115 | 2 | Flags & Length | 0x7000 \| (11 + n) (n=512: 0x720B = 523) |
| 117 | 1 | Vector | VECTOR_DMP_SET_PROPERTY = 0x02 |
| 118 | 1 | Address & Data Type | 0xA1 |
| 119 | 2 | First Property Address | 0x0000 |
| 121 | 2 | Address Increment | 0x0001 |
| 123 | 2 | Property Value Count | 1 + n (n=512: 0x0201) |
| 125 | 1 | START Code | 0x00 (0xDD = per-address priority, M6) |
| 126 | n | Property values | DMX slots |

Total = 126 + n. With n = 512 → 638. Variable n is allowed (1..=512). We send the used length unless `always_full_universe`.

* **Sequence** (receiver rule, E1.31 §6.7.2, VERIFY section number): `diff = (new as i8).wrapping_sub(last as i8)`; the receiver discards the packet when `diff <= 0 && diff > -20`. We increment by 1 per packet per universe per source. That includes repeated/keep-alive packets and stream-terminated packets.
* **Priority:** the receiver takes the highest-priority source per universe. Equal priority from multiple sources is handled by receiver-specific merge (HTP is common; the standard leaves it implementation-defined, VERIFY).
* **Preview_Data** (bit7): packets intended for visualizers only. We set it for "preview copies" (07 visualizer feeds) so real fixtures ignore them.
* **Stream_Terminated** (bit6): on disarm, device disable, universe removal or shutdown, we send **3** packets per universe with the bit set (E1.31 requires three; VERIFY) and with the last data. Then that universe stops.
* **Force_Synchronization** (bit5): 0 (default) = when sync packets stop, receivers hold until sync resumes; 1 = receivers fall back to immediate updates. Default **1** for safety: if our sync stream dies, data still flows (Q-04-7).
* **Network data loss timeout:** receivers consider a source lost after 2.5 s (E131_NETWORK_DATA_LOSS_TIMEOUT). Our keep-alive in `ChangeOnly` mode must therefore resend ≤ 1 s (we use 800 ms; E1.31 §6.6.1 permits reducing the rate for unchanged data with a minimum refresh, VERIFY exact wording).
* **CID**: per engine installation (persisted in engine config; generated as UUID v4 on first run). It can be overridden per project or per device (Q-04-1). Two engines with the same CID is an error (detected via discovery, §13.3).

#### 8.3.2 E1.31 Synchronization Packet (49 bytes)

| Off | Size | Field | Value |
|---|---|---|---|
| 0 | 16 | Root preamble/postamble/ACN ID | as above |
| 16 | 2 | Flags & Length | 0x7000 \| 33 (0x7021) |
| 18 | 4 | Vector | VECTOR_ROOT_E131_EXTENDED = 0x00000008 |
| 22 | 16 | CID | |
| 38 | 2 | Flags & Length | 0x7000 \| 11 (0x700B) |
| 40 | 4 | Vector | VECTOR_E131_EXTENDED_SYNCHRONIZATION = 0x00000001 |
| 44 | 1 | Sequence Number | separate counter for the sync stream (per sync address) |
| 45 | 2 | Synchronization Address | sync universe |
| 47 | 2 | Reserved | 0 |

Sent to the multicast group of the sync universe (or unicast to each device in the group for unicast transport), after all data packets referencing that sync address for the frame (§10.4). The sync universe need not carry data. We default to `sync_universe = 7962` (arbitrary). The user can choose; the receiver must be configured to match.

#### 8.3.3 E1.31 Universe Discovery Packet

| Off | Size | Field | Value |
|---|---|---|---|
| 0–37 | | Root layer | vector VECTOR_ROOT_E131_EXTENDED (0x00000008); Flags&Length = 0x7000 \| (104 + 2·k) (= total length 120 + 2k minus 16) |
| 38 | 2 | Framing Flags & Length | 0x7000 \| (82 + 2·k) |
| 40 | 4 | Vector | VECTOR_E131_EXTENDED_DISCOVERY = 0x00000002 |
| 44 | 64 | Source Name | |
| 108 | 4 | Reserved | 0 |
| 112 | 2 | Discovery layer Flags & Length | 0x7000 \| (8 + 2·k) |
| 114 | 4 | Vector | VECTOR_UNIVERSE_DISCOVERY_UNIVERSE_LIST = 0x00000001 |
| 118 | 1 | Page | 0-based |
| 119 | 1 | Last Page | |
| 120 | 2·k | Universes | sorted ascending, **BE** u16, k ≤ 512 per page |

* VERIFY the exact length arithmetic against the standard; golden tests will pin it (Wireshark's `acn` dissector validates).
* Sent every **10 s** (E131_UNIVERSE_DISCOVERY_INTERVAL) to universe **64214** → multicast 239.255.250.214:5568, listing all universes this source (CID) is transmitting. Multicast only, on each interface with sACN devices. Prebuilt at plan compile; a periodic job on Output.

### 8.3b DDP — Distributed Display Protocol (3waylabs)

UDP port **4048**. Primary source: 3waylabs DDP specification page (VERIFY all fields; that host was not reachable while drafting this).

| Off | Size | Field | Notes |
|---|---|---|---|
| 0 | 1 | Flags | bits 7–6 version (01 = v1 → 0x40); bit4 T (timecode present); bit3 S (storage); bit2 R (reply); bit1 Q (query); bit0 P (push) |
| 1 | 1 | Sequence | low 4 bits: 1..=15, 0 = sequence not used; upper bits reserved (VERIFY) |
| 2 | 1 | Data type | bit7 C (customer-defined); bit6 R reserved; bits 5–3 TTT type (0 undefined, 1 RGB, 2 HSL, 3 RGBW, 4 grayscale); bits 2–0 SSS bits per pixel element (0 undefined, 1 = 1, 2 = 4, 3 = 8, 4 = 16, 5 = 24, 6 = 32) |
| 3 | 1 | Destination ID | 0 reserved; 1 = default output device; 2–249 custom; 246 control (JSON) ; 250 config (JSON); 251 status (JSON); 254 DMX transit; 255 all devices (VERIFY 246) |
| 4 | 4 | Data offset | **BE**, byte offset into the device's data space |
| 8 | 2 | Data length | **BE**, payload bytes |
| (10) | 4 | Timecode | only if T flag set (**BE**, NTP-style fractional seconds, VERIFY) |
| 10/14 | n | Data | |

* Header 10 bytes (14 with timecode). Payload per packet: **1440** bytes max by default (= 480 RGB or 360 RGBW pixels; divisible by 3, 4, 6 and 8, so pixels never straddle packets). Configurable `max_payload` up to 1450-ish for a 1500 MTU (VERIFY spec recommendation of 1440 vs 1480).
* **Data type byte:** RGB 8-bit = `0b00_001_011` = **0x0B**; RGBW 8-bit = `0b00_011_011` = 0x1B; RGB 16-bit = `0b00_001_100` = 0x0C. Many deployed senders put **0x01** and WLED accepts it (WLED treats the stream as RGB/RGBW by its own configuration, VERIFY). `DdpTypeSel::Auto` uses 0x01 for devices discovered as WLED and the spec-correct value otherwise.
* **Push:** P = 1 on the **last** packet of a frame for that device. The receiver displays on push. `PushMode::BroadcastPush` (multi-device sync): data packets carry P = 0. After all devices have been sent, one packet with P = 1, length 0 and ID 255? is sent to the subnet broadcast (VERIFY the spec's recommended form of a sync push; WLED behaviour on zero-length push must be tested).
* **Sequence:** we increment once per **frame** and use the same value for all packets of that frame. This lets receivers detect frame mixing (VERIFY spec intent: per packet or per frame; both are tolerated by WLED). The value cycles 1..=15.
* **Query/discovery:** a packet with Flags = 0x40 | Q (0x02), ID 251 (status) and length 0, sent to the broadcast address, makes devices reply (R flag set) with a JSON body, e.g. `{"status":{"man":"…","mod":"…","ver":"…","mac":"…","push":true}}` (VERIFY schema). ID 250 queries configuration (`{"config":{"ip":…,"nm":…,"gw":…,"ports":[{"port":0,"ts":0,"l":…,"ss":…}]}}`, VERIFY).
* Address space: bytes. A device's ports (03 `PortAddressing::PortNative`) concatenate into one stream: the physical port order defines the offsets (byte offset = running sum of the previous ports' wire bytes, including `Dark` nodes). There is no separate byte-offset addressing field; addressing is described only by 03's `PortAddressing` (ERRATA E3).

### 8.4 KiNET (Color Kinetics / Signify)

UDP port **6038**. KiNET is proprietary; layouts below come from public reverse-engineering (open-source drivers such as the `kinet` Python/OLA implementations). **Every field is VERIFY** against captures from real power supplies (e.g. PDS-60, sPDS-480).

Common header (6 + … bytes):

| Off | Size | Field | Value |
|---|---|---|---|
| 0 | 4 | Magic | 0x4ADC0104 **LE** → bytes `04 01 DC 4A` |
| 4 | 2 | Version | 0x0001 (v1) or 0x0002 (v2), LE |
| 6 | 2 | Type | 0x0101 DMXOUT (v1); 0x0108 PORTOUT (v2); 0x0001 discover-supplies; 0x0002 discover-reply (LE) |
| 8 | 4 | Sequence | LE; 0 accepted by most supplies |

**v1 DMXOUT** (one "universe" per supply, or per port on multi-port v1 supplies):

| Off | Size | Field | Value |
|---|---|---|---|
| 12 | 1 | Port | 0 (v1 single universe) |
| 13 | 1 | Flags | 0 |
| 14 | 2 | Timer | 0 |
| 16 | 4 | Universe | 0xFFFFFFFF (LE) ("any") |
| 20 | 1 | Start code | 0x00 |
| 21 | ≤512 | Data | |

**v2 PORTOUT** (per physical port on multi-port supplies; pixel data in 3-byte RGB units):

| Off | Size | Field | Value |
|---|---|---|---|
| 12 | 4 | Universe | 0xFFFFFFFF |
| 16 | 1 | Port | 1..=16 (1-based) |
| 17 | 1 | Pad | 0 |
| 18 | 2 | Flags | 0 |
| 20 | 2 | Length | LE, data bytes (≤ 512) |
| 22 | 2 | Start code | 0x0000 (VERIFY 0x0FFF variants seen in drivers) |
| 24 | n | Data | |

* There is no sync and no ack. Health is send-errors only, plus optional discover replies (M3+).
* Address space: per-port universes of ≤ 512 bytes (v2) / one 512-byte universe (v1). Max rate typically 30–40 Hz; we default the device max to 40 Hz (VERIFY).

### 8.5 TPM2.net

UDP port **65506**. Source: the tpm2 protocol documents (German/English PDF "TPM2 / TPM2.net"). VERIFY packet-number base.

| Off | Size | Field | Value |
|---|---|---|---|
| 0 | 1 | Start | 0x9C |
| 1 | 1 | Packet type | 0xDA data; 0xC0 command; 0xAA response |
| 2 | 2 | Frame size | **BE**, payload bytes in this packet |
| 4 | 1 | Packet number | 1-based index of this packet within the frame (VERIFY 0 vs 1 base; Glediator/Jinx use 1-based) |
| 5 | 1 | Number of packets | total packets for this frame |
| 6 | n | Data | n ≤ 1490 |
| 6+n | 1 | End | 0x36 |

* Packets for a frame are sent in order. Receivers typically display after the last packet (`packet_number == number_of_packets`). We size packets in pixel multiples: 1488 = 496 RGB px default (VERIFY), or 1490 if `split_pixels`.

### 8.6 OPC — Open Pixel Control

**TCP** port **7890** (Fadecandy and others).

| Off | Size | Field | Value |
|---|---|---|---|
| 0 | 1 | Channel | 0 = broadcast to all strips; 1..=255 strip/channel |
| 1 | 1 | Command | 0 = Set 8-bit pixel colours (RGB triplets); 255 = System exclusive (Fadecandy: system ID 0x0001, VERIFY) |
| 2 | 2 | Length | **BE**, data bytes (≤ 65535 → max 21845 RGB px per message) |
| 4 | n | Data | RGB |

* TCP on the Output thread: the socket is connected **off RT** (Control/NetHub, non-blocking connect with timeout), then installed into Output as a non-blocking stream.
* Output writes each frame with `writev(header, payload)`. **Partial write:** the remaining bytes go into a per-connection pending buffer (preallocated, capacity = 1 frame). The rest of the frame is written on later wakes. If a new frame becomes due while bytes are still pending, the new frame is **skipped** for that device (counter `opc_frames_skipped`). We never interleave frames.
* Disconnect (EPIPE/ECONNRESET): the device is marked Offline, Output closes nothing. It sends `OutputRt::SocketDead(idx)` to Control through the stats ring; Control reconnects with backoff (250 ms → 5 s) and installs the new stream via `OutputCmd::ReplaceSocket`. The old fd is retired to the Graveyard.
* `TCP_NODELAY` on; `SO_SNDBUF` ≥ 2 frames.

### 8.7 WLED realtime UDP

UDP port **21324** (WLED "UDP realtime" port, configurable on the device). VERIFY all limits against current WLED source (`udp.cpp`).

| Byte | Field |
|---|---|
| 0 | Protocol: 1 = WARLS, 2 = DRGB, 3 = DRGBW, 4 = DNRGB (0 = WLED notifier, not realtime) |
| 1 | Timeout in seconds before WLED returns to its own effects; 255 = stay in realtime until the next reboot? (VERIFY; some docs say 255 disables the timeout) |
| 2.. | Payload per protocol |

| Protocol | Payload | Max LEDs per packet (VERIFY) |
|---|---|---|
| WARLS (1) | repeated `[index u8, R, G, B]` | 255 (index is 1 byte) |
| DRGB (2) | `R,G,B` from LED 0 | 490 |
| DRGBW (3) | `R,G,B,W` from LED 0 | 367 |
| DNRGB (4) | `start_index u16 BE` at bytes 2–3, then `R,G,B` | 489 per packet; multiple packets for > 489 |

* `WledMode::Auto`: DNRGB for RGB devices (any length), DRGBW for RGBW ≤ 367, else **recommend DDP** (diagnostic I0450). WLED supports DDP natively, and DDP is preferred for RGBW > 367 and for push-synchronized frames.
* There is no frame boundary or sync: WLED updates as packets arrive. The timeout byte defaults to 2 s, so WLED falls back to its own effects if the engine dies (a "show safety" choice; configurable to 255 for installs that must hold).

### 8.8 Common packet hygiene

* Header templates are built at compile time. Only bytes listed in the protocol's `patch` set change at runtime: Art-Net seq (12); sACN seq (111) and options (112); DDP flags (0), seq (1) and timecode; KiNET seq (8–11); TPM2.net none.
* No packet exceeds the interface MTU minus 28 bytes (IPv4 + UDP). The plan validates this against `NetSnapshot` MTU (jumbo frames are not assumed). Max sizes: Art-Net 530, sACN 638, DDP 10+1440, KiNET 536, TPM2.net 1497, WLED 2+1470ish.
* All encoders have `decode` counterparts in `lux-output::decode`. These serve the virtual receiver, golden round-trip tests and IO input.

### 8.9 Timecode and multisync generators (`TcGen` jobs, M4; ERRATA E12)

06 §12.9 decides *what* is generated (`TcGenerator::ArtNet { .. }`, `TcGenerator::Fpp { .. }`, offsets, still mode, behaviour on locate) and owns FPP multisync semantics (06 §12.7, SC-04-7). Because Output is the only writer of output sockets (01 T2, SC-04-5), the **packets are encoded and sent by Output** as `TcGen` periodic jobs (§10.6); the encoders live in `lux-output::tc` next to the decoders that IO uses for chasing (06 §12.5, §12.7). MTC (MIDI out, IO thread) and LTC (audio-out callback) are not network output and stay where 06 places them.

```rust
pub enum TcGenKind {
    ArtNetTimecode { stream_id: u8, fps: TcRate },   // ArtTimeCode, OpCode 0x9700
    FppMultisync,                                     // FPP sync packets (OPEN/START/SYNC/STOP), layout per 06 §12.7
}
pub struct TcGenPlan {                                // compiled into OutputPlan.tc_gens from 06's TcGenerator config
    pub kind: TcGenKind,
    pub socket: SocketKey, pub dest: SocketAddr,      // resolved like any device (§11); broadcast/unicast per 06 `Destination`
    pub header_template: Box<[u8]>,
    pub period: TcPeriod,                             // ArtNet: one packet per TC frame; FPP: 06 `fpp_sync_interval` (+ burst after start/locate)
}
```

**ArtTimeCode (OpCode 0x9700)**, 19 bytes (VERIFY against the Art-Net 4 text):

| Off | Size | Field | Value |
|---|---|---|---|
| 0 | 8 | ID | "Art-Net\0" |
| 8 | 2 | OpCode | 0x9700 **LE** → `00 97` |
| 10 | 1 | ProtVerHi | 0 |
| 11 | 1 | ProtVerLo | 14 |
| 12 | 1 | Filler1 | 0 |
| 13 | 1 | StreamId | 0 = master (Art-Net 4; was Filler2) |
| 14 | 1 | Frames | 0..fps−1 |
| 15 | 1 | Seconds | 0..59 |
| 16 | 1 | Minutes | 0..59 |
| 17 | 1 | Hours | 0..23 |
| 18 | 1 | Type | 0 = Film 24, 1 = EBU 25, 2 = DF 29.97, 3 = SMPTE 30 |

The job reads `transport_clock` (01 C22, 06 `TransportClock`, Copy, triple buffer; reading does not allocate), computes `tc = offset + secs_at(now)` on the 06 frame-rate grid, skips negative values, and patches the five time bytes into its header copy. A `TransportClock.generation` change triggers an immediate extra packet (06 §12.9). FPP multisync packets are built from the same clock (`frameNumber`, `secondsElapsed`, 06 §12.7); their byte layout is pinned by golden tests shared with 06's decoder.

---

## 9. Serial and USB outputs

Serial writes can block (driver buffers, USB scheduling). They therefore run on a **dedicated serial writer thread per serial device** (SC-04-3, folded into 01 §3.1), class `NormalHigh` (01 §3.2). Output treats a serial device like any other device: at its frame job it latches and encodes into a preallocated frame slot, then pushes a slot index into the `serial_slots` ring (01 C32; SPSC, capacity 2, latest-wins: if full, Output overwrites the pending slot). The writer thread blocks on the ring (a futex-free park/unpark from Output is an atomic store plus `Thread::unpark`, which does not block Output), then performs the write. Writer stats come back through an atomic counter block.

```rust
pub struct SerialRt {
    pub slots: [Box<[u8]>; 3],            // preallocated full-frame buffers incl. framing
    pub ring: rtrb::Producer<u8>,         // slot indices
    pub writer: std::thread::Thread,      // for unpark
    pub stats: Arc<SerialStats>,          // atomics: frames, bytes, write_errors, last_write_ns
}
```

### 9.1 Serial TPM2

| Byte | Value |
|---|---|
| 0 | 0xC9 (start) |
| 1 | 0xDA (data frame) |
| 2–3 | Frame size **BE** |
| 4.. | data |
| last | 0x36 (end) |

Typical baud 115200–2 Mbaud. Max fps is computed from baud: `fps_max = baud / 10 / (5 + n)`.

### 9.2 Adalight

| Bytes | Value |
|---|---|
| 0–2 | 'A' 'd' 'a' (0x41 0x64 0x61) |
| 3 | (LED count − 1) >> 8 |
| 4 | (LED count − 1) & 0xFF |
| 5 | checksum = byte3 ^ byte4 ^ 0x55 |
| 6.. | RGB × LED count |

Common baud rates are 115200 and higher (VERIFY receiver sketch defaults). Some firmwares (e.g. WLED's Adalight mode, Hyperion "AWA") differ: an AWA variant uses the header "Awa" and adds a Fletcher checksum (VERIFY); it is not in scope until requested.

### 9.3 ENTTEC DMX USB Pro

Framing (ENTTEC "DMX USB Pro API" document):

| Byte | Value |
|---|---|
| 0 | 0x7E start of message |
| 1 | Label: **6** = Output Only Send DMX Packet Request; 3 = Get Widget Parameters; 10 = Get Widget Serial Number; 5 = Received DMX packet (in); 8 = Receive DMX on change (VERIFY) |
| 2 | Data length LSB |
| 3 | Data length MSB |
| 4.. | Data: for label 6, the DMX **start code (0x00)** followed by 24..=512 slots (VERIFY minimum 24) |
| last | 0xE7 end of message |

* The widget is a USB serial (FTDI) device. Baud is irrelevant to the virtual COM link (set 57600 for compatibility, VERIFY). The widget generates DMX timing itself. Output rate limit is 44 Hz for 512 slots (the widget's DMX refresh). At startup, label 3 queries parameters (break/MAB time, rate), handled by the writer thread before streaming.
* The Pro Mk2 has two universes with additional labels (vendor-specific; VERIFY, M6).

### 9.4 ENTTEC Open DMX (FTDI, no microcontroller)

The host must generate DMX framing itself:

* 250,000 baud, 8 data bits, **2 stop bits**, no parity (8N2).
* **Break** ≥ 92 µs (we use 110 µs), **Mark-After-Break** ≥ 12 µs (we use 16 µs), then start code 0x00 + 512 slots. Frame time ≈ 22.7 ms → max ≈ 44 Hz.
* Break generation: `ioctl(TIOCSBRK)` / `TIOCCBRK` on Linux/macOS, `SetCommBreak`/`ClearCommBreak` on Windows, or `FT_SetBreakOn/Off` with D2XX. Timing precision depends on the OS. The writer thread busy-waits the break and MAB with `spin_until` (01 §4.4 with spin) and measures the actual durations. A `doctor` check reports them. VERIFY achievable timing per OS: USB latency-timer settings (FTDI latency timer 1 ms) matter.
* An alternative timing trick sends a 0x00 byte at a lower baud (e.g. 76,800) to emulate a break. It is optional and deterministic across OSes.
* Open DMX is labelled "best effort" in the UI. DMX USB Pro or Art-Net nodes are recommended for shows.

---

## 10. Output scheduler (`lux-output::rt`)

### 10.1 Runtime structures

```rust
pub struct OutputRt {                      // owned by the Output thread
    pkg: Box<OutputRtPackage>,             // current plan-specific runtime (swappable, §10.7)
    pending_pkg: Option<Box<OutputRtPackage>>,
    queue: TimerQueue,                     // fixed-capacity binary heap of Job (capacity from package)
    batch: SendBatch,                      // preallocated mmsghdr/iovec arrays (cap 1024 packets)
    budget: TokenBucket,                   // global packets/ms and bytes/ms budget
    stats: OutputStatsAccum,               // flushed every 100 ms into output_stats_ring (01 C11)
    dim_lut: [[u8; 256]; MAX_CURVE_CLASSES], // rebuilt when master_dim changes (≤ 8 classes × 256)
    stall: StallFader,                     // 01 §16.1 fade_to_black policy executor
    clock: SystemClock,
}

pub struct OutputRtPackage {               // built by Compiler, moved in via OutputCmd::InstallPlan
    pub epoch: Epoch,
    pub plan: Arc<OutputPlan>,             // last drop never on Output (S3 + output_epoch_ack)
    pub devices: Box<[DeviceRt]>,
    pub sync: Box<[SyncRt]>,
    pub periodic: Box<[PeriodicRt]>,
    pub sockets: Box<[SocketRt]>,          // indices referenced by DeviceRt.socket
    pub carry: Box<[(u32, u32)]>,          // (old device idx, new idx) by DeviceKey → seq & latch carry
    pub queue_capacity: u32,
}

pub struct DeviceRt {
    pub plan: Arc<DevicePlan>,
    pub latch: Box<[u8]>,                  // payload copy
    pub hdrs: Box<[u8]>,                   // mutable header copies
    pub seq: SeqState,
    pub next_frame_at: MonoNs,
    pub slice_cursor: u16,                 // next packet index for Spread pacing
    pub latched_frame: FrameIndex,
    pub state: DevRtState,                 // Active | Disabled | Terminating{remaining: u8} | Hold
    pub change: ChangeDetect,              // per-universe xxh3 + last-sent time (keep-alive)
    pub counters: DevCounters,             // packets, bytes, eagain, errors by errno class, late
}

#[derive(Copy, Clone)]
pub enum Job {
    DeviceFrame { dev: u32 },              // latch + first slice
    DeviceSlice { dev: u32 },              // continue Spread pacing
    Sync { group: u16, frame: FrameIndex },
    Periodic { idx: u16 },                 // ArtPoll, sACN discovery, DDP query
    TcGen { idx: u16 },                    // Art-Net Timecode / FPP multisync generator (§8.9; ERRATA E12)
    Flush,                                 // retry EAGAIN leftovers
}
```

`TimerQueue` is a binary heap over `(MonoNs, seq, Job)` with fixed capacity = devices + sync groups + periodic + TcGen generators + slack. It is allocated in the package, so it never grows.

### 10.2 Main loop

```text
fn run(out: &mut OutputRt):
  loop:
    rt_section!({
      drain output_cmd_ring (C14, ≤ 64 cmds)              // Install plan, arm, identify, socket replace, scan bookkeeping...
      t = queue.peek_time().min(now + 10ms)               // wake at least every 10 ms (heartbeat, cmd drain)
      sleep_until(t)                                       // 01 §4.4 hybrid
      now = clock.now()
      ovr = overrides.snapshot()                           // armed, blackout, freeze, dim, stall
      fo = if !ovr.freeze { frame_bus.read_latest() } else { held }  // one read per wake
      maybe_install_pending(fo)                            // §10.7: activates pending_pkg iff fo.epoch == pkg.epoch
      while let Some(job) = queue.pop_due(now + 50µs):     // coalesce jobs due within 50 µs
          match job:
            DeviceFrame{dev}  => frame_job(dev, fo, ovr, now)
            DeviceSlice{dev}  => slice_job(dev, now)
            Sync{group,frame} => sync_job(group, frame, now)
            Periodic{idx}     => periodic_job(idx, now)
            TcGen{idx}        => tc_gen_job(idx, transport_clock.read(), now)   // §8.9
            Flush             => {}
      batch.flush(&sockets, &mut stats)                    // sendmmsg per socket run
      heartbeat.output.store(now)
      stats.maybe_publish(now)                              // every 100 ms
    })
```

### 10.3 Frame and slice jobs

```text
fn frame_job(dev, fo, ovr, now):
   d = &mut devices[dev]
   schedule_next_frame(d, now)                     // FrameLocked: t_{k+1}+offset ; FreeRun: grid
   if !ovr.armed || d.state == Disabled: return
   if d.slice_cursor < d.plan.packets.len():       // previous frame not finished (overrun)
       d.counters.overruns += 1
       finish remaining slices of previous frame now (budget permitting); return  // never mix frames
   latch(d, fo, ovr)                               // §7.2
   d.slice_cursor = 0
   slice_job(dev, now)

fn slice_job(dev, now):
   d = &mut devices[dev]
   n = match d.plan.pacing { Burst => remaining, Spread{max_burst,..} => min(max_burst, remaining) }
   n = budget.take(n, bytes)                       // global send budget; if 0 → reschedule +1 ms
   for p in d.plan.packets[d.slice_cursor .. d.slice_cursor+n]:
       if change_only && !changed(p) && !keepalive_due(p): continue
       hdr = &mut d.hdrs[p.hdr]
       d.plan.protocol.patch(hdr, p, &mut d.seq, &ctx(last = is_last(p)))
       batch.push(d.socket, d.plan.dest, [hdr, &d.latch[p.payload], trailer?])
   d.slice_cursor += n
   if d.slice_cursor < len: queue.push(now + d.spread_step, DeviceSlice{dev})
   else if let Some(g) = d.plan.sync_group: sync_mark_done(g, dev, now)
```

* **Spread step** = `window_frac · period / ceil(n_packets / max_burst)`. Spread pacing protects receivers with small RX buffers (ESP32 receivers, many pixel controllers with 100 Mbit PHYs) from bursts of hundreds of back-to-back packets. Default pacing: `Burst` for devices with ≤ 32 packets/frame; above that, `Spread{window_frac: 0.4, max_burst: 16}`.
* **Budget:** `TokenBucket` refills at `net.max_pps` (default 200,000 pps) and `net.max_bps` per interface (default 80 % of link speed when known). This protects against misconfigurations that flood a network (01 §15.1). An exhausted budget defers slices; it never drops them.

### 10.4 Sync timing

```text
SyncRt { members: bitset of devices, done: bitset, frame: FrameIndex, guard_us: u32 (default 300) }
fn sync_mark_done(g, dev, now):
   s.done.set(dev)
   if s.done == s.members:                         // all data of this frame sent (handed to kernel)
       queue.push(now + guard_us, Sync{g, frame})
       s.done.clear()
fn sync_job(g, frame, now): send sync packet (ArtSync or E1.31 sync) to group destination
```

* All members of a sync group are forced to `FrameLocked` with the **same offset** and latch the **same FrameOut** (they are scheduled at identical times; the queue pops them in the same wake).
* **Sync deadline:** if some members have not finished by `t_frame + period · 0.8` (e.g. budget stall), the sync is sent anyway (counter `sync_partial`). Otherwise receivers that hold until sync would freeze.
* `guard_us` gives receivers time to process the last data packet before the sync trigger. 300 µs is the default; configurable 0–5,000 µs.

### 10.5 Overrides on Output

| Override (01 §16.2) | Implementation |
|---|---|
| `armed = false` | Frame jobs return early. On disarm, sACN universes get 3 stream-terminated packets (§8.3.1). Other protocols get one final black frame if `disarm_black` (default true), then stop. |
| `blackout` | Latch copies the black template. Change detection forces a send. Effective at the next frame job of each device (≤ 1 device period). |
| `freeze` | Output does not read new FrameOuts. Devices keep resending their latch. |
| `master_dim` | When the value changes, Output rebuilds `dim_lut[class][code] = encode(decode(code)·dim)` for each encode-curve class present (≤ 8 × 256 entries; no allocation). Then it applies the LUT in place over the latch (8-bit codes; 16-bit channels use the high byte LUT and scale the low byte proportionally — an approximation, acceptable for the emergency path). |
| `stall_dim` | Output's own `StallFader` for 01's `fade_to_black` policy; combined multiplicatively with `master_dim` |

### 10.6 Periodic jobs and keep-alive

| Job | Default interval | Destination |
|---|---|---|
| ArtPoll | 2.5 s per interface with Art-Net devices or discovery enabled | directed broadcast:6454 |
| sACN universe discovery | 10 s per interface with sACN multicast devices | 239.255.250.214:5568 |
| DDP status query | 5 s per DDP device (unicast), plus broadcast when discovery is enabled | :4048 |
| Keep-alive (`Keepalive::ChangeOnly{max_gap_ms}`) | resend unchanged universes after `max_gap_ms` (Art-Net 1,000; sACN 800) | — |
| `TcGen` Art-Net Timecode (M4) | one packet per TC frame of the 06 frame-rate grid, plus one immediately on `TransportClock.generation` change | per 06 generator: broadcast or unicast list, :6454 from the interface's Art-Net socket |
| `TcGen` FPP multisync (M4) | 06 `fpp_sync_interval` (default 0.5 s; 4 packets in the first second after start/locate), plus OPEN/START/STOP on transport changes | per 06 generator (FPP multisync port, VERIFY 32320) |

Change detection: per universe/packet `xxh3_64(payload)` compared to the last sent hash (≈ 0.1 ns/byte). It is used only in `ChangeOnly` mode. The default mode is `Continuous`, which sends every frame. Continuous is the most robust choice for live shows; WiFi deployments may choose ChangeOnly.

### 10.7 Plan installation and carry-over

**Rule (ERRATA E7, 01 S2):** `pending_pkg` is activated **exactly** when Output latches the first `FrameOut` with `FrameOut.epoch == pkg.epoch`. `FrameOut.epoch`/`.show` identify the epoch that produced the bytes in `FrameOut.encoded` (on the GPU colour path too, §5.10). `FrameOut.show` is used only for plan lookups; all runtime mutable state (sequence counters, mutable header copies, latches, schedules, change detection, sockets) comes from the package. There is no second mechanism: Output never switches layouts on any other signal.

```text
Compiler, after compile (01 §7.6; Control publishes):
   pkg = build_output_rt_package(new_plan, old_pkg_mirror)   // allocations here, on the Compiler
   output_cmd_ring.push(OutputCmd::InstallPlan(pkg))         // BEFORE the ShowSwap is pushed to Render
   swap_ring.push(ShowSwap{..})

Output:
   on InstallPlan(pkg): pending_pkg = Some(pkg)              // a newer InstallPlan replaces an older pending one
                                                             //   (the older one is retired via output_retired_ring)
   maybe_install_pending(fo):                                // once per wake, before any latch (§10.2)
     if let Some(p) = pending and fo.epoch == p.epoch:
        new = pending.take()
        for (o, n) in new.carry: new.devices[n].seq = take(old.devices[o].seq) ;   // sequence continuity
                                 copy latch if same payload len ; keep next_frame_at (no phase jump)
        old = replace(&mut pkg, new)
        rebuild queue from new devices' next_frame_at (heap of ≤ N, no alloc: capacity in package)
        output_retired_ring.push(old)                         // C30 → Graveyard drops (sockets closed there)
        output_epoch_ack.store(new.epoch)                     // C35
     // fo.epoch < pending.epoch (frames of the old epoch still arriving, e.g. GPU readbacks in flight):
     //   keep using the current package — its layout matches those bytes.
```

* **Unaffected devices see no glitch:** their `DevicePlan` Arc is identical, so seq, latch and phase carry over, and the next frame job happens exactly on schedule.
* **Removed devices:** sACN universes get 3 stream-terminated packets (sent from the old package before it is dropped: Output performs termination for devices absent from the new carry list). Others stop. Devices receive no blackout on removal: removal is an edit, and the receiver holds its last data (configurable `on_remove = black | hold`, default black for one frame).
* `output_retired_ring` (SPSC Output → Graveyard, capacity 8) is 01 channel **C30**; `output_epoch_ack` is **C35** (SC-04-4, folded into 01 §9).
* **M0:** there is no recompile in M0 (no commands, no Compiler thread, no Graveyard thread). Control compiles the plan once at load and sends one `InstallPlan` before Render's first non-empty `ShowSwap`; carry-over and retirement are not exercised.

### 10.8 Device enable/disable and identify

* `OutputCmd::EnableDevice{dev, on}` (live, from `/outputs/{controllerId}/enabled`, i.e. 03 `Controller.enabled`): disable → one black frame (or sACN terminate), then `Disabled`.
* `OutputCmd::Identify{dev, port: Option<u16>}` is the **emergency identify** that works even when Render is stalled: Output overlays a byte-level whole-device or whole-port blink on the latch at `identify_max` (black/full codes from the package; no pixel identity is needed). Everything that needs pixel identity is a test pattern (below).

#### 10.8.1 Test patterns and scan mode (ERRATA E13, SC-08-5)

Output has only wire bytes (after colour order, W extraction and encode curve) and no pixel identity, so **patterns are generated on Render** as a master-Frame override, where bits map to PixelTable indices. The override replaces the mixer's master Frame for the covered devices' pixels and passes through a dedicated *scan* `ColorProgram` (calibration and dither off, fixed W policy, brightness capped by `SafetyCaps.identify_max`), then pass B encodes it normally. 04 defines the shared types (`lux-output`, mirrored in `lux-api::proto`; used by 07 R10 `output.test_pattern` and 08 §13.3):

```rust
pub enum TestPattern {                       // shared with 07 R10 (one enum, one shape)
    SolidR, SolidG, SolidB, SolidW,
    ColorOrder,                              // R,G,B,W on pixels 1–4, then repeat
    Chase { speed_hz: f32 },
    SingleNode { k: u32 },
    GradientRamp,                            // gamma check (O25)
    Count,                                   // port/pixel numbering
    FullWhite,                               // power test; requires a confirm token, shows estimated amps first
}
pub struct TestPatternRequest { pub controller: ControllerId, pub port: Option<u16 /* physical port number */>,
                                pub pattern: TestPattern, pub on: bool, pub confirm: Option<String> }

pub struct ScanMode {                        // exclusive takeover for 08 camera mapping
    pub program: Arc<ScanProgram>,           // Gray-code frame sequence over PixelTable indices (built off-RT by 08/Compiler)
    pub devices: SmallVec<[ControllerId; 8]>,
}
```

* `ScanMode` is **exclusive** over its devices (normal content is suppressed on them; other devices keep running), **refused while show lock is on**, and **cleared by blackout and panic** (SC-08-5). Starting it requires the `scan.run` permission (SC-08-1).
* Scan programs are installed into Render through the ShowSwap-like path and **retired via the Graveyard**; no `Arc` to a program is ever last-dropped on Render or Output (01 S3).
* `OutputCmd::TestPattern` carries **bookkeeping only** (which devices are under an overlay, pattern frame ids to watch). Output records `pattern_sent { id, mono_ns }` per device in `OutputStats` (C11) when it sends the first packet of a frame carrying that pattern frame id, so the camera pipeline can align capture frames to emitted frames. Output never does per-pixel bit tests.
* Test-pattern frames are ordinary `FrameOut`s, so pacing, sync and epoch rules (§10.7) apply unchanged. `engine.status` lists active overlays (01 §5.4.1).

### 10.9 Hooks reserved for video outputs

Surface outputs (03) do not pass through this scheduler. Exception: LED-processor protocols that send pixels over Ethernet (e.g. raw Ethernet LED-processor formats; M6) would become `EncoderKind` variants here. 03's `SurfacePlan` presentation timing uses the same 01 output timing contract.

### 10.10 Timing guarantees and measurement

* Per device, `lateness = actual_send_start − scheduled`. Histogram buckets: 50 µs to 10 ms. p99 < 1 ms is the target (G1).
* For a `FrameLocked` device, if the newest FrameOut is not the expected `k` at job time, `late_frames += 1` and the latest frame is sent (01 §4.5).
* Linux optional precision path (M6): `SO_TXTIME` + ETF qdisc gives NIC-timed launch for Spread pacing.

---

## 11. Sockets, interfaces and the network hub

### 11.1 NetHub (Control thread, non-RT)

```rust
pub struct NetHub {
    ifaces: Vec<IfaceInfo>,                    // name, index, ipv4 addrs+masks, mac, mtu, link speed (if known), up
    sockets: HashMap<SocketKey, SharedUdp>,
    watcher: IfaceWatcher,                     // netlink (Linux) / SCNetworkReachability+getifaddrs poll (macOS) / NotifyIpInterfaceChange (Windows)
}
pub enum SocketKey {
    ArtNet { iface: IfaceIdx },                // bound iface_ip:6454, SO_BROADCAST, SO_REUSEADDR
    SacnMcast { iface: IfaceIdx },             // ephemeral port, IP_MULTICAST_IF, TTL, LOOP
    UdpUnicast { iface: IfaceIdx },            // ephemeral, shared by DDP/KiNET/TPM2.net/WLED/sACN-unicast on that NIC
    Tcp { device: ControllerId },              // OPC
}
pub struct SharedUdp {
    pub send: Arc<socket2::Socket>,            // given to Output (non-blocking)
    pub recv: Arc<socket2::Socket>,            // try_clone() → IO thread (blocking with timeout)
}
```

* **One socket, two threads:** Output only sends and IO only receives on the same underlying socket (`try_clone` dup's the fd). Concurrent `send` and `recv` on one UDP socket are safe at the OS level. This keeps 01 T2 strict: only Output writes to output sockets, including ArtPoll and discovery.
* Art-Net is bound to `iface_ip:6454`. The IO thread also needs Art-Net *input* on 6454 from any interface. Rule: the Art-Net socket per interface serves both output and input reception for that interface. A wildcard 0.0.0.0:6454 receive socket is opened **only** if no interface-bound socket covers a needed interface. On Linux, broadcast packets are delivered to sockets bound to a specific IP only if the bound address matches; directed broadcasts to 2.255.255.255 need a wildcard or `SO_BINDTODEVICE` socket (VERIFY per OS). Hence: Linux uses `SO_BINDTODEVICE` + `0.0.0.0:6454` per interface (needs CAP_NET_RAW? VERIFY: `SO_BINDTODEVICE` requires CAP_NET_RAW before kernel 5.7, unprivileged afterwards). Windows/macOS use a wildcard receive socket plus per-interface send sockets with `IP_BOUND_IF` (macOS) or a bound source IP (Windows). This is an OS matrix the integration tests cover (§17.4).

### 11.2 Socket options

| Option | Value | Notes |
|---|---|---|
| `O_NONBLOCK` / `FIONBIO` | on | always for Output's handle |
| `SO_SNDBUF` | request 4 MiB (configurable) | Linux caps at `net.core.wmem_max` (default ~208 KiB); read back actual value; W0424 if < largest burst bytes; `doctor` suggests sysctl |
| `SO_BROADCAST` | on for ArtNet, DDP/TPM2.net broadcast | |
| `IP_MULTICAST_IF` | interface address | sACN |
| `IP_MULTICAST_TTL` | 1 (default) | config `sacn.ttl` |
| `IP_MULTICAST_LOOP` | off; on if a local receiver/visualizer is enabled | |
| `IP_TOS` | 0 default; option DSCP CS3/EF for prioritized lighting VLANs | VERIFY E1.31/ANSI recommendations on DSCP |
| `IP_MTU_DISCOVER` | `IP_PMTUDISC_DONT` (Linux) | avoid EMSGSIZE surprises; packets ≤ MTU by plan |
| `SO_BINDTODEVICE` / `IP_BOUND_IF` / bound source IP | per interface | §11.1 |

### 11.3 Send path (Output, RT)

```rust
pub struct SendBatch {
    entries: Box<[SendEntry]>,     // cap 1024
    iov: Box<[IoSlice<'static>]>,  // 3 per entry (header, payload, trailer) — lifetimes erased; valid until flush
    #[cfg(target_os = "linux")] mm: Box<[libc::mmsghdr]>,
    addrs: Box<[SockAddrStorage]>,
    len: usize,
}
```

* **Linux:** consecutive entries on the same socket are flushed with one `sendmmsg` (up to 1024). Partial return `k < n`: if `errno == EAGAIN/ENOBUFS`, the rest stays queued and a `Flush` job is scheduled at +250 µs. Retries continue for at most `eagain_retry_us = 2000` from the original time; after that, the packets are dropped and counted (`eagain_drops`).
* **Windows:** `WSASendTo` with an array of `WSABUF` per packet. `WSAEWOULDBLOCK` is handled the same way. VERIFY whether `WSASendMsg` batching or RIO (Registered I/O) is needed at 240k pps (M6 evaluate RIO).
* **macOS:** `sendmsg` per packet (no public batch API). Benchmark target: 100k pps per core (VERIFY). macOS `sendmsg_x` is private and is not used.
* Errors are classified into `ErrClass { WouldBlock, NoBufs, HostUnreach, NetUnreach, ConnRefused, MsgSize, AccessDenied, Other }` and counted per device. Errors never stop sending to other devices.

### 11.4 Interface changes

The `IfaceWatcher` (Control) detects a link going up/down, an IP change or an interface removal. Then:

1. It marks affected devices `Stale` (health) and emits a `DeviceEvent::InterfaceChanged`.
2. It recreates the sockets for that interface and sends `OutputCmd::ReplaceSocket{key, SharedUdp}`. Output swaps the `Arc` and retires the old one (closed by the Graveyard).
3. Devices with `InterfaceSel::Auto` re-resolve the route (`getsockname` after a UDP `connect` probe to the destination, done on Control) and may move interfaces (requires recompiling that device's plan: `DirtySet::controllers`).
4. Sends to a down interface fail with `ENETUNREACH`. They are counted and Output keeps scheduling, so recovery is automatic once sockets are replaced.

---

## 12. Device health

### 12.1 Inputs

| Source | Thread | Signal |
|---|---|---|
| Send counters/errors per device | Output → `OutputStats` (100 ms) | error rates by class, EAGAIN drops, lateness, overruns |
| ArtPollReply | IO | presence, port config, node report, RTT (poll send time stamp from Output stats ↔ reply arrival) |
| DDP status reply | IO | presence, RTT |
| ICMP-derived errors | IO / Output | `ECONNREFUSED`/`EHOSTUNREACH` on recv/send (Linux surfaces ICMP port unreachable on unconnected sockets only via `IP_RECVERR`, VERIFY; enable `IP_RECVERR` on Linux and read the error queue on IO) |
| TCP state | Output/Control | OPC connected/disconnected |
| Serial writer | atomics | write errors, last write time, port disappeared (ENODEV) |
| Neighbour table | IO (1 Hz, optional) | ARP/NDP entry reachable/failed for unicast IPs (Linux `/proc/net/arp` or netlink; macOS/Windows API) — gives presence for one-way protocols |
| WLED `/json/info` | tokio (5 s, only for WLED-identified devices) | presence, LED count, fps, RSSI (WiFi quality) |

### 12.2 State machine (Control-side `DeviceHealth`)

```
              enable
 Disabled ─────────────► Unknown ─── first positive signal ───► Online
    ▲                      │                                     │  │
    │ disable              │ no signal for offline_after (10 s)  │  │ error rate > 5 % over 2 s, or
    │                      ▼                                     │  │ missed 2 expected replies, or RTT > 50 ms p95
    └────────────────── Offline ◄── hard errors persist 3 s ─────┘  ▼
                           ▲      or no reply for offline_after   Degraded
                           │                                         │ recovered for 5 s → Online
                           └───────────── persistent ───────────────┘
 any ── NIC change / resume (01 §4.6) ──► Stale ── re-warm (ARP probe + 1 poll cycle) ──► Unknown
```

```rust
pub struct DeviceHealth {
    pub device: ControllerId,
    pub state: HealthState,                // Disabled | Unknown | Online | Degraded | Offline | Stale | SendOnly
    pub since: MonoNs,
    pub reasons: SmallVec<[HealthReason; 4]>,
    pub pps: f32, pub bps: f32, pub fps: f32,
    pub errors_per_s: f32, pub eagain_drops: u64, pub late_frames: u64, pub overruns: u64,
    pub rtt_ms: Option<f32>,
    pub lateness_p99_us: u32,
    pub last_reply: Option<MonoNs>,
    pub remote: Option<RemoteInfo>,        // from discovery: name, firmware, ports, MAC
    pub limiting: bool,                    // power limiter active for zones on this device
}
pub enum HealthReason { SendErrors(ErrClass), NoReply, HighRtt, ConfigMismatch(String), InterfaceDown, Overrun, BudgetLimited, SerialGone, TcpDisconnected, PowerLimiting }
```

* `SendOnly` applies to devices with no confirmation channel (sACN multicast, KiNET without discovery, TPM2.net). Their state comes from send errors and the optional neighbour table.
* **Config mismatch** (`W0422`-style, live): the ArtPollReply shows the node is not subscribed to a universe we send to it, or a WLED reports a different LED count. These are reported as `Degraded{ConfigMismatch}`, not Offline.
* Health changes emit `DeviceEvent::Health` → 01 `devices` topic (on change, reliable) and `lux_device_state{device}` metrics.
* Health never alters the stream (we keep sending to Offline devices at the normal rate, or optionally at 1 Hz when `offline_throttle` is on, to save WiFi airtime). A receiver that reboots is back in the show the moment it comes up.

---

## 13. Discovery

### 13.1 Architecture

```rust
pub enum DeviceEvent {
    Discovered(DiscoveredDevice),
    Updated(DiscoveredDevice),
    Lost { key: DiscoveryKey },                  // not seen for 3 intervals
    Health(DeviceHealth),
    InterfaceChanged { iface: String },
    SourceConflict { universe: u16, other_cid: Uuid, other_name: String, other_priority: u8 },
}
pub struct DiscoveredDevice {
    pub key: DiscoveryKey,                       // MAC if known, else (protocol, ip, bind index)
    pub protocols: SmallVec<[DiscoveredProto; 3]>,
    pub ip: IpAddr, pub mac: Option<[u8;6]>,
    pub name: String, pub long_name: Option<String>,
    pub vendor: Option<String>, pub model: Option<String>, pub firmware: Option<String>,
    pub ports: SmallVec<[DiscoveredPort; 8]>,    // e.g. Art-Net port-addresses, WLED LED count + rgbw
    pub suggested: Option<SuggestedController>,  // ready-to-adopt ControllerOutput template (protocol, layout, encode curve)
    pub iface: String,
    pub seen: MonoNs,
}
```

* Discovery packets are **sent** by Output (periodic jobs). Replies are **parsed** on IO (Art-Net, sACN, DDP), or on tokio (mDNS, HTTP). Everything converges on a Control-side `DiscoveryRegistry`, which de-duplicates by MAC, then IP, and matches entries to configured controllers.
* Adoption: `StageCommand::Controller(Adopt{ discovery_key, template })` (undoable), from 07 UI or 08 agents.

### 13.2 Per-protocol

| Mechanism | Send | Receive | Yields |
|---|---|---|---|
| ArtPoll | Output, every 2.5 s | IO on Art-Net socket | nodes, port-addresses (in/out), names, MAC, multi-bind, sACN capability (Status2), refresh rate |
| sACN universe discovery | Output (our list) every 10 s | IO joins 239.255.250.214 on sACN interfaces | other sources (CID, name, universes) → conflict detection: another source on our universes with ≥ our priority → `SourceConflict` warning |
| DDP query | Output (broadcast, 5 s while the discovery panel is open, else 30 s) | IO on UDP unicast socket | DDP devices (status JSON: manufacturer, model, version, MAC, push support) |
| mDNS | tokio (`mdns-sd` crate) | browse `_wled._tcp.local.` and `_ddp._udp.local.` (VERIFY whether any device advertises `_ddp._udp`) | WLED devices → HTTP `GET /json/info` (`leds.count`, `leds.rgbw`/`lc`, `name`, `ver`, `mac`, `udpport`) → suggestion: DDP with pixel count |
| FPP | tokio: `_fpp._udp`? / FPP multisync discovery (UDP 32320, VERIFY) | | Falcon Player instances: multisync semantics are owned by 06 (FSEQ/multisync, M4); 04 lists them, and Output sends any multisync master packets as `TcGen` jobs (§8.9) |
| Vendor (M6) | tokio | Advatek (VERIFY its UDP discovery protocol/port), Falcon (HTTP), Kulp/FPP HTTP API | config push targets (§13.6) |

### 13.3 Loop and conflict detection

* Our own packets coming back (multicast loop, Art-Net broadcast echo) are filtered by source IP ∈ our interface IPs, and by CID == ours for sACN.
* Another source with **our CID** → error `DuplicateCid` (two engines running the same config).
* Input universes (05) that coincide with our outputs on the same network → `W0460` loop warning (01 E20).

### 13.4 Security notes

* Discovery replies are untrusted input. Decoders are bounds-checked and fuzzed. Strings are NUL-truncated, UTF-8 lossy and length-capped.
* mDNS-advertised HTTP endpoints are contacted only on local networks (RFC 1918 / link-local / configured subnets). Discovered names are never interpolated into commands without escaping (08 agents see them as data).

### 13.5 Interval and traffic budget

Discovery traffic is < 1 % of the send budget. ArtPoll replies may burst (hundreds of nodes), and IO reads them with a 4 MiB `SO_RCVBUF`.

### 13.6 Config push (M6, sketch)

```rust
pub trait ConfigPush: Send + Sync {             // tokio side, lux-engine
    fn vendor(&self) -> &'static str;
    async fn read(&self, dev: &DiscoveredDevice) -> Result<RemoteConfig, PushError>;
    async fn plan(&self, want: &ControllerOutput, have: &RemoteConfig) -> Result<PushPlan, PushError>;  // diff, preview
    async fn apply(&self, plan: &PushPlan) -> Result<(), PushError>;   // always previewed + confirmed
}
```

IC names map to vendor pixel-type names through `IcSpec.vendor_names` (§15.2).

---

## 14. Input merge for passthrough (HTP/LTP/priority)

Use cases: a lighting console sends DMX/sACN into LuxGraph, and LuxGraph forwards it merged with its own render. Examples: house lights, or a backup console taking over some universes.

### 14.1 Model

```rust
pub struct PassthroughRule {                     // in ControllerOutput
    pub out_universe: u16,                       // in this device's address space
    pub sources: Vec<InputUniverseRef>,          // Art-Net (port-address, optional source IP) / sACN (universe, optional CID)
    pub include_engine: bool,                    // merge our rendered data too
    pub mode: MergeMode,
    pub channel_range: Option<Range<u16>>,       // restrict merge to channels
    pub source_timeout_ms: Option<u32>,          // default: Art-Net 10 000 (VERIFY Art-Net merge timeout), sACN 2 500
}
pub enum MergeMode {
    Htp,                // per channel max
    Ltp,                // per channel: latest changed source wins
    Priority,           // sACN priority per source (whole universe); ties → HTP
    InputOverEngine,    // any live input source replaces engine data for covered channels
    EngineOverInput,    // engine wins where engine value > 0 (else input)
}
```

### 14.2 Input bank (IO → Output, lock-free)

```rust
pub struct InputUniverseBank {                   // allocated by Control for referenced inputs only
    pub slots: Box<[InputSlot]>,
}
pub struct InputSlot {
    pub key: InputUniverseRef,
    pub buf: triple_buffer::TripleBuffer<InputFrame>,   // IO writes, Output reads latest
}
#[derive(Clone)]
pub struct InputFrame {
    pub source: SourceId,                        // CID or IP+port-address hash
    pub priority: u8,
    pub rx: MonoNs,
    pub len: u16,
    pub data: [u8; 512],
    pub change_gen: [u32; 512],                  // generation counter of the last change per channel (for LTP)
}
```

* IO keeps up to `MAX_SOURCES_PER_UNIVERSE = 4` sources per input universe (one InputSlot each). A fifth source is ignored and counted.
* LTP: IO compares each received frame with the previous one from the same source and stamps `change_gen[ch] = global_gen` for changed channels. The engine source gets the same treatment at latch time (Output compares with the previous latch).

### 14.3 Merge at latch (Output, RT)

```text
fn merge(dev, rule, now):
   out = &mut dev.latch[universe_range(rule.out_universe)]
   live = sources where now - src.rx < timeout
   match rule.mode:
     Htp:  for ch in range: out[ch] = max(engine?[ch], max(live[*].data[ch]))
     Ltp:  for ch: pick value from source with max change_gen[ch] (engine included)
     Priority: p = max(live.priority, engine_priority); among sources with p → HTP
     InputOverEngine: if any live: out[ch] = htp(live)[ch]
     EngineOverInput: out[ch] = if engine[ch] > 0 { engine[ch] } else { htp(live)[ch] }
```

Cost is ≤ 512 × sources operations per merged universe (trivial). Timeouts make a disconnected console fade out of the merge (as a hard cut; an optional `release_fade_ms` is M4).

---

## 15. IC database (`lux-ic`)

### 15.1 Schema

```rust
pub struct IcSpec {
    pub id: IcId,                          // slug: "ws2812b"
    pub name: String,                      // "WS2812B"
    pub aliases: Vec<String>,              // "WS2812B-V5", "NeoPixel"
    pub vendor: Option<String>,            // "Worldsemi"
    pub interface: IcInterface,
    pub emitters: SmallVec<[Emitter; 6]>,  // logical channels in the IC's native order of *outputs* (OUT1..OUTn)
    pub default_order: ColorOrder,         // typical strip wiring order (e.g. GRB)
    pub wire_depth: BitDepth,              // bits per channel on the wire (8, 12, 16)
    pub pwm_bits: Option<u8>,              // effective PWM resolution if different
    pub pwm_hz: Option<u32>,               // PWM frequency (camera flicker relevance)
    pub global_brightness: Option<GlobalBrightness>,   // APA102-style
    pub current_control: Option<CurrentControl>,       // TM1814/SM16825-style per-chain current setting
    pub voltage_v: SmallVec<[f32; 3]>,     // typical supply voltages of products using it
    pub ma_per_channel: f32,               // typical full-duty current per channel at nominal product config (VERIFY per product)
    pub quiescent_ma: f32,
    pub pixels_per_ic: u8,                 // TM1809 = 3 RGB pixels per IC; usually 1
    pub leds_per_channel: u8,              // 12 V WS2811 strips: 3 LEDs in series per channel (power model uses ma_per_channel as-is)
    pub white: WhiteSemantics,             // None | W(cct_hint) | WarmCool{ww_cct, cw_cct} | Amber | WarmCoolAmber
    pub redundant_data: bool,              // dual signal / backup data line (WS2813/WS2815/GS8208)
    pub vendor_names: Vec<(String, String)>, // ("falcon","WS2811"), ("advatek","WS2811"), ("wled","WS281x")
    pub refresh: RefreshModel,             // derived timing for refresh limit calcs
    pub notes: String,
    pub verify: bool,                      // true until checked against datasheet + hardware
    pub sources: Vec<String>,              // datasheet references
}

pub enum IcInterface {
    OneWireNrz { bit_rate_hz: u32, t0h_ns: u32, t1h_ns: u32, reset_us: u32, inverted: bool, alt_rates_hz: SmallVec<[u32; 2]> },
    Spi { max_clock_hz: u32, framing: SpiFraming },
    Manchester { bit_rate_hz: u32, framing: ManchesterFraming },   // TLS3001
    Dmx512,                                                         // pseudo-IC for DMX ports / fixtures
}
pub enum SpiFraming { Apa102, Sk9822, Ws2801, Lpd8806, P9813, Sm16716, Lpd6803, Hd108 }
pub struct GlobalBrightness { pub bits: u8, pub kind: GbKind /* Pwm | CurrentScale */ }
pub struct CurrentControl { pub bits_per_channel: u8, pub framing: CurrentFraming }
pub enum ColorOrder { Rgb, Rbg, Grb, Gbr, Brg, Bgr, Custom(SmallVec<[Emitter; 6]>) }
pub struct RefreshModel { pub bits_per_ic: u16, pub bit_time_ns: u32, pub frame_overhead_us: u32 }
```

* **Storage:** `crates/lux-ic/data/ics.json` (schema `luxgraph/ic-db@1.0.0`), embedded via `include_str!` and parsed at startup. Projects may add or override entries in `stage/ic_overrides.json` (same schema, merged by id).
* **Note on order:** for single-wire RGB chips, "native order" is the chip's OUT1/2/3 assignment. Real strips wire LEDs differently, hence `default_order` (strip convention) and per-port `color_order`. The plan uses `color_order ?? ic.default_order`.

### 15.2 Initial entries

All rows are `verify: true` until checked against datasheets and hardware. Current figures are typical *per colour channel at full duty* for common products; they vary per product, so measure (§6.2).

| id | Ch / emitters | Default order | Depth | Interface | Rate / clock | Typ. V | Reset / latch | Current (mA/ch) | Notes |
|---|---|---|---|---|---|---|---|---|---|
| ws2811 | 3 RGB | RGB (strips often BRG/GRB) | 8 | 1-wire NRZ | 800 kHz (400 kHz mode) | 5/12/24 (ext.) | ≥ 50 µs (newer datasheets ≥ 280 µs) VERIFY | 18.5 (const. current outputs; 12 V: 3 LEDs series) | most common bullet-node IC; `leds_per_channel` 3 for 12 V |
| ws2812b | 3 | GRB | 8 | 1-wire NRZ | 800 kHz; T0H 0.4 µs, T1H 0.8 µs ±150 ns VERIFY | 5 | ≥ 50 µs (V5: ≥ 280 µs) | ~12–20 VERIFY | integrated LED |
| ws2813 | 3 | GRB | 8 | 1-wire NRZ, dual data (BIN) | 800 kHz | 5 | ≥ 280 µs | ~12 | broken-pixel bypass |
| ws2815 | 3 | GRB | 8 | 1-wire NRZ, dual data | 800 kHz | 12 | ≥ 280 µs | ~15 VERIFY | 12 V integrated |
| ws2814 | 4 RGBW | RGBW? VERIFY (strips seen as WRGB) | 8 | 1-wire NRZ | 800 kHz | 12/24 | ≥ 280 µs | VERIFY | external-IC RGBW |
| ws2816 | 3 | GRB | 16 | 1-wire NRZ | 800 kHz | 5/12 | VERIFY | VERIFY | 16-bit RGB |
| ws2805 | 5 RGBCW | RGBCW? VERIFY | 8 | 1-wire NRZ | 800 kHz VERIFY | 12/24 | VERIFY | VERIFY | RGB + warm/cool white |
| sk6812 | 3 | GRB | 8 | 1-wire NRZ | 800 kHz | 5 | ≥ 80 µs VERIFY | ~12–20 | WS2812B-compatible |
| sk6812_rgbw | 4 RGBW | GRBW | 8 | 1-wire NRZ | 800 kHz | 5 (12 V variants) | ≥ 80 µs | ~12–20 | W CCT variants (WW/NW/CW): `white` cct_hint |
| sk6812_wwa | 3 WW,CW,A | VERIFY (often marketed as "W/W/A": OUT1 = CW?, OUT2 = WW?, OUT3 = Amber) | 8 | 1-wire NRZ | 800 kHz | 5/12 | ≥ 80 µs | VERIFY | tunable white + amber; no RGB → extraction plan uses Lut3d or a dedicated tunable-white solver |
| sk6805 | 3 | GRB | 8 | 1-wire NRZ | 800 kHz | 5 | ≥ 80 µs VERIFY | ~5 VERIFY | mini packages (1515/2427) |
| apa102 | 3 + 5-bit global | BGR | 8 (+5 gb) | SPI (APA102 framing) | up to ~20 MHz VERIFY | 5 | — (clocked) | ~20 | PWM ~20 kHz (APA102C) VERIFY; global brightness via PWM |
| sk9822 | 3 + 5-bit global | BGR | 8 (+5) | SPI (SK9822 framing) | ~15 MHz VERIFY | 5 | — | ~20 | global brightness = current scaling; needs extra end frame (§15.3) |
| hd107s | 3 + 5-bit global | BGR | 8 (+5) | SPI (APA102 framing) | up to 40 MHz VERIFY | 5 | — | ~20 | PWM ~27 kHz VERIFY |
| hd108 | 3 + per-ch 5-bit gain | RGB? VERIFY | 16 | SPI (HD108 framing) | VERIFY | 5 | — | VERIFY | 16-bit SPI |
| ws2801 | 3 | RGB | 8 | SPI (WS2801) | ≤ 25 MHz | 5/12 | clock low ≥ 500 µs | ~20 VERIFY | legacy |
| lpd8806 | 3 | GRB | 7 (MSB=1) | SPI (LPD8806) | ≤ 20 MHz VERIFY | 5 | zero bytes: ceil(n/32) | ~20 | 7-bit; we map code8 >> 1 |
| lpd6803 | 3 | RGB | 5 | SPI (LPD6803) | VERIFY | 5/12 | VERIFY | VERIFY | 15-bit colour + start bit |
| p9813 | 3 | BGR | 8 | SPI (P9813) | ≤ 15 MHz VERIFY | 5/12 | — | VERIFY | flag byte per pixel |
| tm1803 | 3 | RGB? VERIFY | 8 | 1-wire NRZ | 400 kHz VERIFY | 12 | ≥ 24 µs VERIFY | VERIFY | old 12 V nodes |
| tm1804 | 3 | RGB? VERIFY | 8 | 1-wire NRZ | 800 kHz VERIFY | 12 | VERIFY | VERIFY | |
| tm1809 | 9 (3 × RGB) | RGB | 8 | 1-wire NRZ | 800 kHz VERIFY | 12 | VERIFY | VERIFY | `pixels_per_ic = 3` |
| tm1814 | 4 RGBW | WRGB? VERIFY | 8 | 1-wire NRZ (+ current header) | 800 kHz VERIFY | 12/24 | VERIFY | programmable | per-chain constant-current header (§15.3) |
| tm1829 | 3 | RGB? VERIFY | 8 | 1-wire NRZ, inverted idle VERIFY | 800 kHz VERIFY | 12 | VERIFY | VERIFY | code 0xFF on some channel reserved VERIFY |
| tm1914 | 3 | GRB? VERIFY | 8 | 1-wire NRZ, dual data | 800 kHz | 12 | VERIFY | VERIFY | fail-over data line |
| ucs1903 | 3 | RGB | 8 | 1-wire NRZ | 800 kHz / 400 kHz | 5–12 | ≥ 24 µs VERIFY | VERIFY | |
| ucs2903 | 3 | RGB | 8 | 1-wire NRZ | 800 kHz VERIFY | 12/24 | VERIFY | VERIFY | |
| ucs2904 | 4 RGBW | RGBW VERIFY | 8 | 1-wire NRZ | 800 kHz VERIFY | 12/24 | VERIFY | VERIFY | |
| ucs8903 | 3 | RGB | 16 | 1-wire NRZ | 800 kHz VERIFY | 12/24 | VERIFY | VERIFY | 16-bit |
| ucs8904 | 4 RGBW | RGBW | 16 | 1-wire NRZ | 800 kHz VERIFY | 12/24 | VERIFY | VERIFY | 16-bit RGBW |
| gs8208 | 3 | RGB? VERIFY | 8 | 1-wire NRZ, dual data | 800 kHz | 12 | ≥ 280 µs VERIFY | VERIFY | breakpoint continuation |
| sm16703 | 3 | RGB | 8 | 1-wire NRZ (WS2811-compatible) | 800 kHz | 5/12 | VERIFY | VERIFY | WS2811 drop-in |
| sm16704 | 4 RGBW | VERIFY | 8 | 1-wire NRZ | 800 kHz | 12 | VERIFY | VERIFY | |
| sm16716 | 3 | RGB | 8 | SPI (SM16716: per-pixel start bit, 25 bits) VERIFY | VERIFY | 5/12 | VERIFY | VERIFY | |
| sm16825 | 5 RGBCW | RGBCW? VERIFY | 16 | 1-wire NRZ (+ current bits) VERIFY | 800 kHz VERIFY | 12/24 | VERIFY | programmable | 16-bit 5-ch |
| tls3001 | 3 | RGB | 12 | Manchester | ~1 Mbps? VERIFY | 12 | reset + sync frames | VERIFY | needs controller support; rare |
| ink1003 | 3 | RGB | 8 | 1-wire NRZ (WS2811-compatible) | 800 kHz | 12 | VERIFY | VERIFY | |
| fw1906 | 5 RGBCW? VERIFY (WLED lists "FW1906 GRBCW") | GRBCW VERIFY | 8 VERIFY | 1-wire NRZ | 800 kHz VERIFY | 12/24 VERIFY | VERIFY | VERIFY | |
| dmx512 | n | — | 8 | Dmx512 | 250 kbaud | — | break/MAB | — | pseudo-IC for DMX ports/fixtures |
| generic_rgb8 / generic_rgbw8 / generic_rgbww8 / generic_rgb16 / generic_rgbw16 | 3/4/5/3/4 | RGB… | 8/16 | (unspecified) | — | — | — | user-set | for receivers that hide the IC (WLED, unknown controllers) |

### 15.3 SPI/special framings (used by serial/USB pixel bridges in M6 firmware, and documented for config push and validation)

| Framing | Layout |
|---|---|
| APA102 | start frame 32 × 0 bits; per LED `111gggg g` (3 ones + 5-bit global) then B, G, R; end frame ≥ n/2 bits of 1 (or 0) clocks — VERIFY recommended end-frame form |
| SK9822 | like APA102, plus a "reset frame" of 32 × 0 bits after the data and the end frame (VERIFY) |
| WS2801 | 24 bits per LED, RGB; latch: clock low ≥ 500 µs |
| LPD8806 | per LED G, R, B as `1ccccccc` (7-bit); latch: `ceil(n/32)` zero bytes (VERIFY) |
| P9813 | start 32 × 0 bits; per LED: flag byte `11 ~B7 ~B6 ~G7 ~G6 ~R7 ~R6`, then B, G, R; end 32 × 0 bits |
| TM1814 | per chain: 4-byte current setting (W, R, G, B or per datasheet order) followed by its bitwise inverse, then pixel data (VERIFY) |
| HD108 | per LED: 16-bit header (1 start bit + 3 × 5-bit gains), then 3 × 16-bit colour (VERIFY) |

These matter for us when (a) our own receiver firmware (M6) drives pixels from DDP, and (b) validating port configs (e.g. SPI ports need clock-capable controller outputs).

### 15.4 Refresh limit calculation

```
frame_time_us(n_px) = (n_px / pixels_per_ic) · bits_per_ic · bit_time_ns / 1000 + frame_overhead_us
  1-wire 800 kHz RGB8: bits_per_ic = 24, bit_time = 1250 ns → 30 µs per pixel
  e.g. 680 px → 20.4 ms + 0.28 ms reset ≈ 20.7 ms → max ≈ 48 Hz
max_hz(port) = 1e6 / frame_time_us(n_px)
```

W0420 fires when the device rate exceeds `max_hz` (receivers drop or tear frames). The UI suggests splitting ports or lowering the rate.

### 15.5 API

```rust
impl IcDb {
    pub fn builtin() -> &'static IcDb;
    pub fn with_overrides(&self, o: &[IcSpec]) -> IcDb;
    pub fn get(&self, id: &str) -> Option<&IcSpec>;             // aliases resolved, case-insensitive
    pub fn search(&self, q: &str) -> Vec<&IcSpec>;              // UI/agent
    pub fn layout(&self, id: &str, order: Option<&ColorOrder>, depth: Option<BitDepth>) -> Result<ChannelLayout, IcError>;
    pub fn max_hz(&self, id: &str, n_px: u32) -> Option<f32>;
}
```

---

## 16. Live-show edge cases and failure modes

| # | Situation | Behaviour |
|---|---|---|
| O1 | Render stalls | Output resends the last latch per device at normal rate. 01 stall policy (`hold`/`fade_to_black`/`blackout`) runs on Output via `stall_dim`. |
| O2 | Render late by < 1 period | FrameLocked device sends the latest available frame (`late_frames++`). No waiting. |
| O3 | Output overrun (too many packets for the period) | The device finishes its previous frame before latching a new one; frames are skipped, never mixed (`overruns++`). Health: `Degraded{Overrun}`. Diagnostics suggest Spread tuning, rate reduction or a NIC upgrade. |
| O4 | Socket send buffer full (EAGAIN/ENOBUFS) | Retry ≤ 2 ms, then drop and count. Other devices unaffected. W0424 hint. |
| O5 | NIC unplugged | `ENETUNREACH` counted; devices `Offline`/`Stale`; sockets re-created on link-up; streaming resumes automatically (§11.4). |
| O6 | IP change by DHCP mid-show | Same as O5. ArtPollReply source IP updates. Art-Net unicast destinations are static config unless "follow discovery" is enabled (then the destination is updated by recompiling that device). |
| O7 | Receiver reboots | It receives continuous data when it comes back. sACN receivers hold on our continuing stream. DDP/WLED pick up on the next push. |
| O8 | Plan edit during show | Unchanged devices continue untouched (§10.7). Changed devices switch at an epoch boundary. sACN universes removed → 3 terminate packets. |
| O9 | Another sACN source at higher priority | Receivers follow it (by design). We emit `SourceConflict` warning (§13.3). |
| O10 | Two engines with the same CID (backup machine cloned) | `DuplicateCid` error on both. The UI offers "regenerate CID". |
| O11 | Power limiter engages heavily during a white flash | Instant attack keeps current ≤ limit. 500 ms release avoids pumping. Meters show it. Sustained → `PowerLimiting` health warning. |
| O12 | Corrupted IC override (channel count ≠ order length) | Compile error E0410. The previous plan stays live (01 §7.5). |
| O13 | NaN/Inf from a buggy node | 02's sanitize epilogue removes them. The colour pass also clamps with `max(0, min(x, FRAME_MAX))` (NaN-safe ordering via `f32::clamp` after an `is_nan` mask) before the matrix. |
| O14 | Serial device unplugged | Writer gets ENODEV/EIO → `SerialGone` health. The writer thread retries open every 1 s. Output keeps filling slots (latest-wins, no blocking). |
| O15 | OPC TCP stall | Partial write → pending; frames skipped while pending; disconnect → reconnect with backoff (§8.6). |
| O16 | Clock resume after sleep (01 §4.6) | Devices `Stale`; the queue is rebuilt from `now` (no burst catch-up); ARP warm-up: one ArtPoll/DDP query, and the first data packet may be dropped while ARP resolves (Linux queues `unres_qlen` packets, VERIFY default 101 vs 3). |
| O17 | ARP cold start with hundreds of unicast destinations | At arm, Output sends one small probe (ArtPoll unicast or DDP status query) to every unicast destination, 10 ms before the first data frame, so ARP resolves before data. |
| O18 | Disarm / shutdown | sACN: 3 stream-terminated packets per universe. Others: one black frame if `disarm_black`. WLED devices return to their own effects after the timeout byte. |
| O19 | Blackout while Render is hung | Works: Output reads the atomic and copies black templates (01 E19). |
| O20 | Universe map collision across devices (two devices send the same sACN universe on the same network) | Compile warning W0461 (same universe, same transport scope, different devices) unless explicitly allowed (backup). |
| O21 | Very large show exceeds one Output thread | Bench-derived limit check at compile (`PlanStats.pps` vs `output.max_pps_single_thread`, default 250k on Linux). Warning plus advice; per-NIC Output threads are M6 (01 Q15). |
| O22 | WLED over WiFi drops packets | DDP push semantic: a frame with a lost packet shows partially old data until the next frame. Recommend DDP + ≤ 40 Hz + `offline_throttle`. Health shows loss via the WLED `/json/info` fps (if available). |
| O23 | Multicast flooding on an unmanaged switch | Doc + `doctor` hint: IGMP snooping; option to use unicast sACN. Universe discovery on 64214 is suppressible (`send_discovery=false`). |
| O24 | Art-Net node expects 512-channel packets | `always_full_universe` per device; auto-suggested when ArtPollReply/vendor is known to need it (table maintained in `lux-output/data/quirks.json`). |
| O25 | Receiver applies its own gamma unbeknownst | Colours look too dark/contrasty. The calibration wizard (07) includes a "gamma check" pattern (`gen.test_pattern` ramp, 02); `EncodeCurve::ReceiverGamma` fixes it. |
| O26 | Strobe effect + power limiter + dithering interplay | Dither state resets when the duty is 0 (zero_hold), so no sparkle in blacks between flashes; the limiter does not alter blacks. |

---

## 17. Testing strategy

### 17.1 Unit tests

| Area | Cases |
|---|---|
| Art-Net encoder | port-address split (0, 15, 16, 255, 256, 32767), even-length padding (odd 3 → 4), sequence wrap 255→1 skipping 0, sequence disabled = 0 |
| sACN encoder | Flags&Length for n = 1, 2, 170·3, 511, 512; options bits combos; universe 1 / 63999 / multicast address calc (U=1 → 239.255.0.1; U=256 → 239.255.1.0; U=63999 → 239.255.249.255); sync packet length 49; discovery pagination (0, 1, 512, 513, 1024 universes → pages/last page) |
| DDP encoder | 1440 chunking for 1, 480, 481, 1000 px RGB; push only on last; seq cycles 1..15; data type byte per layout; timecode flag adds 4 bytes |
| KiNET/TPM2.net/OPC/WLED | header constants; WARLS index cap 255; DNRGB start index BE; TPM2 packet numbering; OPC partial write state machine with a mock socket |
| Serial | TPM2 framing; Adalight checksum (n=1 → hi=0, lo=0 → 0x55; n=256 → hi=0, lo=255 → 0xAA); ENTTEC label 6 length with start code |
| Plan compile | 170/128 conventions; split vs non-split boundaries; null pixels; reverse; grouping average; overlap detection; Art-Net/sACN limits; 16-bit layouts; fixture `Fixed` slots |
| Colour | matrix from 709 primaries == identity (±1e-6); D65→D65 Bradford = identity; CCT 6504 K ≈ D65 xy (±0.003); gamut preserve keeps hue (atan2 of opponent axes ± 0.5°) |
| Extraction | greedy conservation `c_in = c_out + Σ k·v`; W never > 1; Boost ≥ Accurate brightness; dual-white t monotone in b/r |
| Limiter | proportional exact scale; priority reduces class 0 first down to floor; global cap; attack instant, release linear |
| Dither | constant input v over 255 frames: mean code ≈ v·255 (± 1/255); zero_hold yields exact zeros |
| IC db | JSON schema validation; every entry's `emitters.len() == default_order.len()`; refresh calc for ws2812b 680 px ≈ 20.7 ms |
| Decoders | round trip encode→decode for every protocol |

### 17.2 Golden-packet tests

* `tests/golden/<protocol>/<case>.{json,bin}`: an input description (layout, values, seq state) and the exact expected bytes, reviewed by hand and verified with **tshark** dissectors in CI (`tshark -r case.pcap -T json` must decode fields: artnet, acn (sACN), ddp (Wireshark has a DDP dissector? VERIFY), kinet (no dissector, VERIFY)). pcaps are generated by `tools/golden-gen`.
* Cases per protocol: minimal packet, full universe, boundary universe numbers, sync, discovery, terminate.
* `insta` snapshots for `OutputPlan` summaries of fixture projects (stable textual dump of segments and packets).

### 17.3 Property tests (`proptest`)

1. **Plan coverage:** for random stage configs (ports, counts, starts, split policy, reverse, nulls), every PixelTable pixel assigned to a port appears in exactly one segment set (split pixels: slots complete), segments never overlap, and every segment fits in its packet payloads.
2. **Round-trip:** random frame → colour pass with identity profile → encode → decode via `lux-output::decode` → equals the expected quantized values per pixel.
3. **Power invariant P1:** random frames, random PSU/zone limits/policies → estimated current after limiting ≤ limit + ε, per zone and PSU, every frame; P2: per-pixel channel ratios preserved (within quantization).
4. **Extraction:** random in-gamut colours and random calibrated emitter vectors → conservation within 1e-5, all outputs in [0,1].
5. **Sequence:** random send/skip patterns → receiver acceptance rule (E1.31) accepts all our packets in order.
6. **Monotonicity:** colour pass output codes are monotone non-decreasing in brightness for a fixed input colour (with dithering off).

### 17.4 Integration tests

| Test | Setup | Assert |
|---|---|---|
| Virtual receiver loopback | engine + `tools/lux-recv` over loopback (Art-Net, sACN unicast and multicast join, DDP) | decoded frames match golden pixel dumps; M0: the two-track golden frame end to end (03 patch → 02 graphs → 05 mixer → 04 colour/output → `lux-recv`) |
| Network namespace (Linux CI) | `ip netns` + veth pairs + `tc netem` (delay 1 ms, jitter 0.2 ms, loss 1 %) | pacing lateness p99 < 1 ms on sender; health transitions (loss → Degraded); stream continues |
| Interface flap | `ip link set down/up` in netns | `Offline` → recovery < 2 s after link-up; no Output stall (heartbeat continuous) |
| Multicast | two netns receivers joined to 239.255.0.1 | both receive; TTL 1 respected; discovery packets on 239.255.250.214 every 10 s ± 50 ms |
| Sync | 20 universes + sync universe | sync packet after the last data packet of each frame, guard ≥ 300 µs, same frame index in all |
| Plan hot swap (M1) | edit one controller while streaming 50 devices | unaffected devices: no seq discontinuity, no extra/missing frames; edited device switches exactly at the first FrameOut of its epoch (also with GPU readbacks in flight, M3) |
| Scan mode (M5) | `ScanMode` on 2 of 4 devices, then blackout | pattern frames decoded by `lux-recv` map to the expected PixelTable indices; other devices unaffected; blackout clears the mode; `pattern_sent` timestamps present |
| TcGen (M4) | transport playing at 25 fps, Art-Net TC generator | ArtTimeCode packets decoded by 06's decoder match `TransportClock` within one frame; generation change → immediate packet |
| Allocation guard | 10 s steady state with all encoders + colour pipeline + power limiting + merge (M0: the blocking CI steady-state test covering render, mixer, colour and output) | zero allocs in Render colour pass and Output loop |
| OS matrix | Linux/macOS/Windows runners | socket binding scheme (§11.1) receives ArtPollReply and broadcast input; sendmmsg/WSASendTo paths |
| Serial | pseudo-TTY pair (`socat`) on Linux | TPM2/Adalight/ENTTEC framing received; writer thread blocking does not affect Output heartbeat |
| Hardware-in-the-loop (nightly, lab) | ESP32 WLED (DDP, realtime UDP), a commercial pixel controller (Art-Net + sACN, e.g. Falcon/Advatek), ENTTEC DMX USB Pro, Open DMX + DMX analyzer | visual + analyzer timing (break/MAB), ArtPollReply decode on real nodes, KiNET supply if available |

### 17.5 Fuzzing

`cargo-fuzz` targets: ArtPollReply decoder, ArtDmx/sACN/DDP input decoders, DDP JSON reply parser, IC JSON loader, WLED `/json/info` parser. Corpus seeded from captures. Invariants: no panics, no OOB, bounded allocation.

### 17.6 Benchmarks (criterion, nightly on dedicated runners)

* Colour pass CPU: ns/pixel for RGB, RGBW greedy, RGBWW dual-white, Lut3d; 100k px on a Pi 5 (target ≤ 4 ms total with 3 pool threads) and 1M px on desktop (≤ 6 ms with 8 threads).
* Output: packets/s single thread with sendmmsg (target ≥ 250k pps Linux desktop, ≥ 40k pps Pi 5), latch memcpy cost, merge cost.
* GPU colour pass (M3): 1M px pass A+B+limiter ≤ 1 ms on a mid-range GPU.

### 17.7 Calibration verification

Synthetic: generate device primaries; render 709 test colours; simulate emission via `N_dev`; compute ΔE2000 vs. target (< 1 for in-gamut colours). Real (M3 lab): spectrometer (e.g. i1Pro-class) measurements of a calibrated strip, ΔE report in CI artefacts (manual run).

---

## 18. Spine changes proposed (resolved)

All SC-04 items were **accepted** in `ERRATA-review-1.md` and are **folded into the spine** (00 §18) and into 01's thread/channel tables. The table is kept as history; the "Resolution" column states how each was folded in and which amendments the review attached. Related verdicts on other specs that bind 04 are listed below it.

| ID | Spine § | Change | Resolution |
|---|---|---|---|
| SC-04-1 | §10 (colour pipeline order), §5.4 step 7 | **brightness → (look curve) → calibration incl. white balance → gamut map → explicit-W merge + extraction → device response → safety caps → power estimate/limit → encode curve → dither → quantize/pack** (§5.1); "gamma" split into an optional artistic *look* curve and a *receiver-compensation* encode curve, both identity by default. | **Folded into spine.** §2.3 now matches §5.1 (ERRATA E16). 03's per-port `gamma` is removed (ERRATA E3). |
| SC-04-2 | §10 | The colour pipeline runs in **Render** as a two-pass kernel writing wire-layout bytes into `FrameOut.encoded`; Output only latches, merges passthrough input, applies emergency overrides, patches headers and sends. | **Folded into spine** (closes 01 Q14). Amendment: the GPU path keeps `FrameOut.epoch` equal to the epoch of the encoded bytes (§5.10, 01 S2, ERRATA E7). |
| SC-04-3 | §5.1 thread table | **Serial writer** threads (one per serial device, NormalHigh), fed by Output through an SPSC latest-wins ring. | **Folded into spine** and 01 §3.1 (ring = 01 C32). |
| SC-04-4 | 01 §9 channel inventory | `output_retired_ring`, `InputUniverseBank` triple buffers, serial slot rings, `OutputCmd::{InstallPlan, ReplaceSocket, EnableDevice, Identify, TestPattern}`, `output_epoch_ack`. | **Folded into 01 §9** (C30 `output_retired_ring`, C31 `input_universes`, C32 `serial_slots`, C35 `output_epoch_ack`; C14 carries the `OutputCmd` variants). Amendment: the package activates on the first `FrameOut` of its epoch (§10.7, ERRATA E7); `TestPattern` is bookkeeping only (§10.8.1, ERRATA E13). |
| SC-04-5 | §5.1 / 01 T2 | Output sends **all** packets on output sockets, including discovery and poll packets; IO only receives on cloned handles. | **Folded into spine** and 01 T2. Consequence: 06's Art-Net Timecode and FPP multisync generation are Output `TcGen` jobs (§8.9, §10.6; ERRATA E12). |
| SC-04-6 | §6 Frame | Confirm 02's W contract (explicit additive calibrated white) and premultiplied α; α ignored at output. | **Folded into spine** (closes 02 Q9). |
| SC-04-7 | §10 Discovery | sACN discovery = send our list + listen for conflicts; DDP discovery via status queries; FPP multisync owned by 06. | **Folded into spine.** Sending of any FPP multisync packets still goes through Output (SC-04-5, §8.9). |

Verdicts on other specs that change 04:

| Verdict | Effect in 04 |
|---|---|
| SC-03-6 **rejected** (crate cycle), replaced per ERRATA E3 | Output document types are data-only in `lux-stage::output_doc` (fields owned here, §3); `lux-output`/`lux-color` → `lux-stage` (§2.1). Fields merged with 03's `Controller`/`Port`; one name `ProtocolSettings`. |
| SC-03-1 accepted (ERRATA E4) | `compile_output_plan` consumes `&PatchTable` + `&ChannelTable` from `CompiledShow.stage: Arc<CompiledStage>`; `PortPixelMap`/`FixtureChannelMaps` deleted (§4.1, §4.8). |
| SC-03-5 accepted as amended | Port params use `/outputs/{controllerId}/ports/{portIndex}/{param}` with the physical port number; `{portId}` dropped (§3). |
| SC-05-2, SC-05-9 accepted (ERRATA E8) | No `/master/brightness` and no limiter-multiplier input; colour stage 1 = `output · port · prop_brightness` (§3, §5.1, §5.11, §6.6). |
| SC-08-1, SC-08-5 accepted (ERRATA E13, E22) | `ScanMode`/`TestPattern` generated on Render (§10.8.1); `scan.run` and `safety.config` permissions guard scan mode and `SafetyCaps`/`PowerModel` edits. |

---

## 19. Milestone breakdown

### M0 — First light (unified M0 scope, ERRATA E15)

M0 threads are Control (load plus synchronous full compile, including `compile_output_plan`), Render (+ rayon pool, which runs the colour pass), Output and Supervisor. There is no Compiler, IO, API or Graveyard thread, no network API, no commands and no recompile: the plan is compiled once at load and installed once.

| Item | In M0 | Not in M0 (milestone) |
|---|---|---|
| Encoders | **Art-Net ArtDmx + ArtSync**; **sACN data packet** (multicast + unicast, priority, seq), **sACN sync packet**, **stream-terminated ×3** on shutdown; **DDP** data with push | ArtPoll/Reply, sACN discovery (M3); KiNET, TPM2.net, OPC, WLED, serial (M3); `TcGen` timecode/multisync (M4) |
| Decoders | ArtDmx, sACN data, DDP in `lux-output::decode` (for `tools/lux-recv` and round-trip tests) | ArtPollReply, DDP JSON (M3) |
| Plan compile | From 03's `PatchTable` (Art-Net/sACN/DDP controllers, `Sequential`/`Absolute`/`PortNative` addressing, `null_pixels_start`, `reverse`, `Gap` → `Dark`) for ports with IC `ws2811`, `ws2812b`, `sk6812_rgbw`, `generic_rgb8`, `generic_rgbw8`; 8-bit RGB/RGBW layouts; colour order; 170/128 conventions; no split; reverse; nulls; diagnostics E0401–E0403, E0410; full (non-incremental) compile on Control | grouping, split pixels, 16-bit, DMX fixtures/`ChannelTable` (M3); incremental per-device compile and package hot-swap (M1) |
| Colour | CPU pass into `FrameOut.encoded`: **output brightness** → `Native` calibration → `Preserve` gamut → explicit-W merge + **greedy W extraction** (RGBW; uncalibrated W = (1,1,1)) → `EncodeCurve::{Linear, ReceiverGamma}` → 8-bit quantize and pack, with colour order | look curve, `Gains` (M1); calibration matrices, CCT, dual white, response curves, dithering, 16-bit (M3); GPU kernels (M3); Lut3d (M3+) |
| Power | none | meters, PSUs, zones, limiting (M3) |
| Scheduler | Output thread with `TimerQueue`; `FreeRun` and `FrameLocked{FixedUs}` offset; `Burst` pacing; latch copy; `armed`/`blackout` override atomics; sync jobs for ArtSync/E1.31 sync; Linux `sendmmsg` with portable `send_to` fallback; one `InstallPlan` + `output_epoch_ack` for the initial plan | adaptive offset, dim LUT, stall fader (M1); Spread pacing, send budget, ChangeOnly keep-alive (M2); periodic discovery jobs (M3); `TcGen` (M4) |
| Sockets | Static interface selection by IP (`InterfaceSel::ByIp`); Art-Net socket bound to iface:6454; sACN multicast socket; unicast socket | W0424 send-buffer warning, NetHub watcher (M1); interface-change handling, shared recv handles to IO (M3) |
| Shutdown / CLI | SIGINT/SIGTERM: black frame plus sACN stream-terminated; SIGUSR1 toggles blackout; `--arm` arms output | — |
| Health | Output counters (packets, bytes, errors, EAGAIN) logged every 5 s with `FrameStats` | `devices` topic (M1); state machine, discovery (M3) |
| IC db | JSON schema + loader + the 5 entries above + `max_hz` calculator | full list (M3) |
| Virtual receiver | `tools/lux-recv` only: Art-Net, sACN (multicast join), DDP via `lux-output::decode`; terminal output and spatial PNG output via 03's `layout_json` | — |
| Tests | Golden packets (Art-Net/sACN/DDP, tshark-checked); decoder round trips; patch→plan unit tests; two-track golden frame end to end through `lux-recv`; blocking CI steady-state zero-allocation test covering colour and output (with 01/02/05 for render and mixer) | netns/pacing, OS matrix, hot swap (M1+) |

M0 exit: the demo project streams a two-track mix to `tools/lux-recv` (and optionally a real Art-Net/sACN node and a WLED via DDP), the golden-frame and golden-packet tests pass, the allocation guard is green, and output counters plus pacing lateness are logged.

### M1 — Studio

* `devices` topic with counters; diagnostics surfaced in the UI; plan summary query (`output.plan` read API for 07/08).
* Emergency identify via `OutputCmd::Identify`; Render-side `TestPattern` overlays for 07 R10 `output.test_pattern` (§10.8.1).
* Incremental per-device compile (per `PatchController`) on the Compiler thread and package hot-swap with seq carry-over (§10.7); `output_retired_ring` (C30) to the Graveyard.
* Colour profile editing: `Gains`, `LookCurve`, `EncodeCurve` with live params (`/outputs/*/brightness`, `/outputs/*/ports/{portIndex}/brightness`, `/white_amount`).
* Dim LUT + stall fader (01 M1 stall policy); adaptive FrameLocked offset; SO_SNDBUF read-back and W0424.

### M2 — Live

* Input merge for passthrough (§14) on top of 05's Art-Net/sACN input (IO M2).
* sACN priority UI; preview-flag streams for visualizers.
* Spread pacing + global budget; ChangeOnly keep-alive.
* `output.*` LiveOps exposed over MCP (read-only plan/health for agents).

### M3 — Stage

* All remaining protocols: KiNET v1/v2, TPM2.net, OPC, WLED realtime (WARLS/DRGB/DRGBW/DNRGB), serial TPM2, Adalight, ENTTEC DMX USB Pro, Open DMX (serial writer threads).
* Discovery: ArtPoll/Reply, sACN discovery (send + listen + conflicts), DDP query, mDNS WLED + `/json/info`, adoption flow.
* Health state machine with all inputs (§12), ARP warm-up, interface changes (socket replacement, shared recv handles to IO), sleep/resume handling.
* Full colour pipeline: `Primaries` calibration with Bradford adaptation, CCT (live, interpolated), dual-white and RGBAW extraction, response curves, temporal dithering, 16-bit layouts, split pixels, grouping, fixture pixel bars (`PatchSegment::Dmx` + `ChannelTable` attribute slots).
* Power: PSUs, injection zones, proportional + priority policies, meters, `PowerLimiting` health, measurement wizard data.
* GPU colour pass above threshold; CPU/GPU parity tests.
* Full IC list (§15.2), with VERIFY items resolved against datasheets and lab hardware.

### M4 — Arrangement

* Absolute channel map export for FSEQ (06): `OutputPlan::channel_map()` gives FPP-compatible absolute channel numbering (start channel per controller, per universe).
* `TcGen` Output jobs (§8.9, §10.6; ERRATA E12): Art-Net Timecode and FPP multisync master packets from `transport_clock` (C22) for 06's generators.
* Show-mode hardening: `offline_throttle`, quirks table, `on_remove` policies, merge release fades.

### M5 — AI

* `ScanMode` (exclusive, refused under show lock, cleared by blackout/panic; Render-generated patterns through the scan `ColorProgram`) with per-device `pattern_sent` timestamps for 08 camera auto-mapping (§10.8.1, ERRATA E13); latency calibration (engine → photon) helpers.
* Agent-friendly plan queries (which pixels map to which universe/channel) and validated adoption commands.

### M6 — Scale

* Vendor config push (Falcon, FPP, Advatek, WLED) through `ConfigPush`; per-NIC Output threads; `SO_TXTIME` pacing; Windows RIO evaluation; zero-copy latch ring; Lut3d multi-emitter calibration with spectrometer import; E1.31 per-address priority (0xDD); sACN IPv6; RDM (if adopted); movers (pan/tilt hold black templates); own receiver firmware protocol support (DDP + extensions, SPI framings §15.3).

---

## 20. Interfaces with other subsystems

### 20.1 Consumed

| From | Item (type names) | Use |
|---|---|---|
| **01** | `MonoNs`, `FrameIndex`, `Clock`, `SystemClock`, `sleep_until`, `ThreadClass`/`promote_current_thread` (Output = RtHighest; serial writers = NormalHigh), `rt_section!`, `RtGuardAlloc`, `rt_log!` | RT loops |
| 01 | `FrameOut` (fields `frame`, `frame_time`, `epoch`, `show`, `encoded: EncodedBuffers`, `flags`), `frame_bus` (C7), `FrameFlags` | handoff |
| 01 | `OutputOverrides` (armed, blackout, freeze, master_dim, stall_dim), stall policy config `watchdog.render_stall` | overrides (§10.5) |
| 01 | `output_cmd_ring` (C14) + `OutputCmd` framework variants (Arm/Disarm/Identify/Enable), `output_stats_ring` (C11), `output_retired_ring` (C30), `input_universes` (C31), `serial_slots` (C32), `output_epoch_ack` (C35), heartbeats (C17), `transport_clock` (C22, read by `TcGen`), Graveyard; thread inventory §3.1 (Serial writers, Output `TcGen`) — 01 §9 is the single channel table | control/telemetry |
| 01 | `CompiledShow.stage: Arc<CompiledStage>` (we read `patch`, `channels`, `pixel_table`), `CompiledShow.output_plan: Arc<OutputPlan>`, `ShowSwap` (replacement `EncodedBuffers`), `StateKey`/`StateObj`/`StatePlan` (limiter + dither state carry-over), `DirtyClass::OUTPUT_PLAN`, `DirtySet.controllers`, `Diagnostic`, `Epoch`; invariants S2 (FrameOut epoch = epoch of the encoded bytes) and S3 | compile & swap |
| 01 | `LiveOp::Output(OutputOp)` incl. `TestPattern(TestPatternRequest)` and `Scan(ScanModeOp)` (01 §5.4.1); permissions `scan.run`, `safety.config` (§15.2) | test patterns, scan, safety |
| 01 | `RtState.slots` / `SlotId` (brightness, CCT, white amount, PSU limits), `ParamRegistry` registration | live params |
| 01 | `Readback.meters: MeterBlock` (we fill `power`), `HealthIssue`, metrics registry, `devices` topic emitter | UI/health |
| **02** | `Frame` semantics: linear, premultiplied α, ≥ 0, ≤ `FRAME_MAX`, `WSemantics::AdditiveCalibratedWhite`; CPU SoA plane layout (`AlignedBuf<f32>` r,g,b,w) and GPU packed `rgbw: array<vec2<u32>>`; `RenderBackend` hook to schedule the colour compute pass after the mixer (`ColorPassGpu` registration) | colour pass input |
| **03** | `Stage` (`Controller` with transport endpoint, `enabled`, embedded `ControllerOutput`; `Port` with `index`, `PortAddressing`, `ic`, `color_order`, nulls, `reverse`, `grouping`, embedded `PortOutput`; power entities and profiles as Document parts), `StageCommand` handler hosting our payloads; the `lux-stage::output_doc` module that hosts our data-only types; `CompiledStage` products `PatchTable` (`PatchController` with per-controller version, `PatchPort`, `PatchSegment::{Pixels, Dark, Dmx}`, `DmxSlot`), `ChannelTable` (+ Render's `ChannelValues`), `PixelTable` (len, emitter classes); `layout_json` exporter (for `lux-recv`); `SurfacePlan` (video outs, reference only); `PropId` brightness (if per-prop brightness exists) | plan compile |
| **05** | The master Frame, already scaled by `/master/intensity` and strobe-limited (no master or limiter input to 04, ERRATA E8); Art-Net/sACN **input decoders running on IO** (shared `lux-output::decode`) writing `InputUniverseBank`, input source identity (`SourceId`) | colour pass & merge |
| **06** | File layout (06 §16.1) for `stage/power.json`, `stage/color_profiles.json`, `stage/ic_overrides.json` (schemas from us); migrations; `TransportClock` (C22) and `TcGenerator` config + FPP multisync semantics (06 §12.7, §12.9) for `TcGen` jobs (M4) | persistence, timecode generation |
| **07** | Requirements: device list, health and discovery adoption UI; calibration wizard; power meters; plan diagnostics; identify and `output.test_pattern` (R10, shared `TestPattern` enum) | — |
| **08** | Requirement: plan/health queries and adoption commands accessible to agents through 01's MCP surface; `ScanMode { program, devices }` + `pattern_sent` timestamps for camera mapping (08 §13.3) | — |

### 20.2 Provided

| To | Item (type names) | Crate |
|---|---|---|
| **01** | `compile_output_plan(...) -> Result<OutputPlan, Vec<Diagnostic>>`, `OutputPlan`, `DevicePlan`, `EncodedBuffers` (layout, capacity rule), `ColorPipeline::run(&OutputPlan, &Frame, &ChannelValues, &RtState, &mut ColorState, &mut EncodedBuffers)` (called in Render step 7), `OutputScheduler`/`OutputRt::run_once`, `OutputRtPackage`, `OutputCmd` 04 variants (`InstallPlan`, `ReplaceSocket`, `EnableDevice`, `Identify`, `TestPattern` bookkeeping), `TestPattern`/`TestPatternRequest`/`ScanMode` types and the scan `ColorProgram`, `TcGen` job kind and timecode encoders, `OutputStats` (incl. `pattern_sent`), `DeviceHealth`, `DeviceEvent`, `HealthReason`, black templates, `NetHub` | lux-output, lux-color |
| **02** | `ColorPassGpu` WGSL kernels (M3) registered as a post-mixer pass; confirmation of the W contract | lux-color |
| **03** | Field specs of the data-only payload types hosted in `lux-stage::output_doc` and embedded in Stage (ERRATA E3): `ControllerOutput`, `PortOutput`, `ProtocolSettings`, `UniverseLayout`, `ColorProfile`, `Calibration`, `LookCurve`, `EncodeCurve`, `PowerModel`, `Psu`, `InjectionZone`, `SafetyCaps`, `Grouping`, `InterfaceSel`, `Destination`; `IcRef`, `IcOverride` (lux-ic); validation fns `validate_controller_output`, `IcDb::layout`, `IcDb::max_hz`; `DiscoveredDevice`/`SuggestedController` for importers (WLED import uses the same suggestion builder) | lux-stage::output_doc (types), lux-output (validation), lux-ic |
| **05** | `InputUniverseBank`, `InputFrame`, `SourceId`; shared decoders `decode::{artdmx, sacn_data, ddp}`; `PsuMeter` in `MeterBlock` | lux-output |
| **06** | `OutputPlan::channel_map() -> ChannelMap` (absolute channel numbering per controller for FSEQ/FPP export); JSON Schemas of 04-owned payloads | lux-output |
| **07** | `TestPattern`/`TestPatternRequest` (R10), `DeviceHealth`, `DeviceEvent`, `PlanSummary` (universes, packets/frame, bytes/s per NIC), diagnostics codes E04xx/W04xx/I04xx, `IcDb::search`, calibration math helpers (`primaries_to_matrix`, `cct_to_xy`) for wizard previews | lux-output, lux-color, lux-ic |
| **08** | Read models `PlanSummary`, `DeviceHealth`, `DiscoveredDevice` (as MCP resources via 01); `Adopt` command payload; `ScanMode` (exclusive, refused under show lock, cleared by blackout/panic) and `pattern_sent` timestamps (`OutputStats.pattern_sent`) | lux-output |

---

## 21. Open questions

| # | Question | Options | Recommendation |
|---|---|---|---|
| Q-04-1 | sACN CID scope | (a) per engine installation; (b) per project; (c) per device | **(a)** with per-project/per-device override. A backup engine running the same project then has a distinct CID, so receivers can merge/prioritize; a cloned machine is detected (`DuplicateCid`). |
| Q-04-2 | Default curve for LED outputs | (a) Linear (physically correct); (b) "legacy gamma 2.2" look | **(a)**. Offer a one-click "legacy look 2.2" preset when importing xLights/Jinx shows, and the gamma-check test pattern in the wizard. |
| Q-04-3 | Latch copy vs zero-copy | (a) copy per device at latch; (b) N-slot frame ring with reader refcounts | **(a)** for M0–M5 (simple, enables merge/dim; ~180 MB/s at 1M px@60 Hz is cheap). Revisit (b) if profiles show it on Pi 5. |
| Q-04-4 | Dithering default | (a) Auto (≥ 90 Hz and 8-bit only); (b) always on; (c) off | **(a)**. Network rates of 40–60 Hz make dithering flicker visible; prefer 16-bit paths. |
| Q-04-5 | Default `channels_per_universe` for RGB | 510 (170 px) vs 512 (split) | **510/no-split** (industry convention: xLights, most controllers). Split is an explicit option. |
| Q-04-6 | ArtSync default | on vs off | **Off** by default (many nodes mishandle it; asynchronous is the Art-Net norm). On automatically for devices whose ArtPollReply advertises sync support (VERIFY whether such a flag exists; else manual). |
| Q-04-7 | E1.31 Force_Synchronization when using sync | 0 (hold without sync) vs 1 (fall back to free-run) | **1**: on sync loss, keep updating rather than freeze. |
| Q-04-8 | Art-Net universe display base | 0-based (protocol) vs 1-based (some vendor UIs) | Store 0-based port-address; UI shows `Net:Sub:Uni` and an optional "1-based display" toggle per controller vendor preset. |
| Q-04-9 | Colour pipeline on GPU before M3 | (a) read back linear Frame and run CPU pipeline; (b) GPU kernels from M1 | **(a)** until M3: one implementation, deterministic, adequate up to ~200k px. |
| Q-04-10 | RDM support | none / Art-Net RDM / E1.33 | None until M6. Discovery via ArtPoll and vendor APIs covers v1 needs. |
| Q-04-11 | Power limiting default when PSUs are configured | estimate-only vs enforce | **Enforce** (it is a safety function) with a visible indicator. `enabled=false` per PSU is estimate-only. |
| Q-04-12 | Where WLED-specific HTTP health polling lives | lux-engine tokio glue vs a lux-output helper thread | **lux-engine tokio glue** (keeps lux-output tokio-free per spine §13); results enter via `DeviceEvent`. |
| Q-04-13 | Universe-change keep-alive default | Continuous vs ChangeOnly | **Continuous** on wired networks (robust, predictable); suggest ChangeOnly for WiFi devices at adoption. |
| Q-04-14 | ESTA manufacturer ID for ArtPoll/ArtPollReply and future firmware | register vs prototype range | Register an ESTA manufacturer code before M3 public release (VERIFY process and cost). Use the prototype range until then. |
| Q-04-15 | DDP sequence semantics | per packet vs per frame | **Per frame** (VERIFY against spec; WLED tolerates both). Pin with a hardware test and make it a quirk-table option. |
| Q-04-16 | `StateKey.instance` for output-side state (limiter, dither) | (a) reserved `GraphInstanceId` hash domain `("output", DeviceKey)`; (b) a `GraphOwner::Output` variant in 02 | **(a)**: no change to 02's `GraphOwner` enum (ERRATA E9 keeps it to Clip/Transition/Insert/Modulator/Preview); 02 to document the reserved hash domain. |

---

Reconciled with ERRATA-review-1 (E-items: E3, E4, E7, E8, E9, E12, E13, E15, E16, E20, E22; spine verdicts SC-04-1–SC-04-7 folded in, SC-03-1, SC-03-5 (amended), SC-03-6 (rejected, replaced by `lux-stage::output_doc`), SC-05-2, SC-05-9, SC-08-1, SC-08-5 applied).
