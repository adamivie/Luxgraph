# M0 verification report

This is an independent review of the M0 implementation, checked against `docs/spec/ERRATA-review-1.md` ("Unified M0 scope", which is normative) and the spine §14.1 exit criteria. Everything was run on Linux x86_64 with rustc 1.97.0 (the pinned toolchain) on 2026-12-07. Nothing under `docs/spec/` was edited.

## 1. Build, lint and test gates

| Gate | Result |
|---|---|
| `cargo fmt --all --check` | PASS |
| `cargo clippy --workspace --all-targets -- -D warnings` | PASS (0 warnings) |
| `cargo clippy --workspace --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | PASS (cross-check, no link) |
| `cargo clippy --workspace --all-targets --target x86_64-apple-darwin -- -D warnings` | PASS (cross-check, no link) |
| `cargo test --workspace` | PASS: 47 suites, 351 passed, 0 failed, 1 ignored (doctest) |
| `cargo test --release` for zero_alloc (lux-engine 4, lux-render 1+1, lux-mixer 1) | PASS |
| `todo!` / `unimplemented!` / `FIXME` / `XXX` in `crates/` and `tools/` | none |
| `unwrap()`/`expect()` outside tests | none. The workspace lints `unwrap_used`/`expect_used` are denied through clippy `-D warnings`, and there are no `allow` overrides in non-test code. |

A flaky test turned up during these runs and is now fixed. `lux-core` proptest `grid_deadlines_strictly_increase` used `k < 2^40`. At 0.1 Hz this overflows `u64` nanoseconds; `FrameGrid::deadline` saturates by design, so consecutive deadlines compared equal. Proptest found `hz = 0.1, k = 1844674408`. The range is now `k < 2^30`, with a comment explaining why. The library code did not change.

## 2. Live runs (release build, loopback)

* **Engine and lux-recv, demo `examples/first-light`, 6 s.** lux-recv completed 242 frames from 1458 packets, with 0 ignored and 0 malformed. Engine: 241 frames, 0 late, 0 errors, 0 RT violations, exit 0. Reading PNG `frame_000100` shows the roofline rainbow with the chase over sACN, and the full 32×16 matrix with the rainbow and the sparkle on both halves: the top half arrives over Art-Net (GRB) and the bottom over DDP. The last PNG is fully black, which is the shutdown black frame.
* **Independent packet check.** I wrote a Python capture on UDP 5568/6454/4048 that parses every field directly from the standards. It does not use the project's decoders. Over a 3 s run it saw:
  * sACN: 250 packets. Every header field is correct. Sequence numbers increase by exactly +1 per universe, and each universe received exactly 3 stream-terminated packets.
  * Art-Net: 244 ArtDmx (port-addresses 10 and 11, even lengths, sequence numbers non-zero) and 122 ArtSync (14 bytes).
  * DDP: 122 packets, all with push set, type 0x0B, id 1, offset 0.
  * Field errors: 0.
* **sACN multicast and sync.** The demo copy was switched to `Multicast` with `sync_universe: 7`. lux-recv joined the groups and completed 121/121 frames in sync mode (372 packets = 2×121 data + 121 sync + 6 terminate + 3 final sync).
* **Signals.** SIGUSR1 toggled blackout on and off (logged). SIGINT stopped the engine gracefully with exit 0.
* **Stress.** `--hz 500` with `LUX_RT_ABORT=1` for 6 s: 2994 frames, 0 RT violations, no abort, 0 output errors, and 8 late frames on an unprivileged container. W0420 was correctly raised because 500 Hz exceeds the ICs' maximum refresh (107.8 Hz for 300×WS2811 and 125.6 Hz for 256×WS2812B, both matching the 04 §15 formula).
* **`render-frames`.** 80 frames rendered twice gave byte-identical `.bin`, `.png`, `layout.json` and `devices.json` (sha256), so the output is deterministic on the VirtualClock. The PNGs look right. `--set /master/intensity=0` gives an all-zero arena. An unknown `--set` path exits with status 1 and an error naming the path.

## 3. Protocol byte layouts (checked independently against the standards)

| Protocol | Fields checked | Result |
|---|---|---|
| sACN E1.31-2018 data | Root: preamble 0x0010, postamble 0, `ASC-E1.17\0\0\0`, flags+len = 0x7000\|(len−16) (0x726E at 512 slots), vector 0x00000004, CID @22. Framing @38: flags+len (0x7258), vector 0x00000002, source name 64 B @44, priority @108, sync address @109, sequence @111, options @112 (0x80 preview, 0x40 terminated, 0x20 force sync), universe @113. DMP @115: flags+len (0x720B), vector 0x02, type 0xA1, first address 0, increment 1, count = slots+1, START code 0 @125 | PASS (code review and live capture) |
| sACN sync | Root vector 0x00000008, framing vector 0x00000001, sequence @44, sync address @45, reserved @47, 49 B | PASS |
| sACN sequence rule | Discard if −20 < (new−last) ≤ 0 (E1.31 §6.7.2) | PASS |
| Art-Net 4 ArtDmx | `Art-Net\0`, OpCode 0x5000 little-endian, ProtVer 14 big-endian, Sequence @12 (1..255, 0 = off), Physical @13, SubUni @14, Net @15 (15-bit Port-Address = Net:SubNet:Universe), Length big-endian @16, even, 2..512 (odd lengths padded in the plan) | PASS |
| ArtSync | OpCode 0x5200 little-endian, ProtVer, Aux1/Aux2, 14 B | PASS |
| DDP | Byte 0 `VV x T S R Q P` (v1 = 0x40, push 0x01, timecode 0x10), seq 1..15 @1, data type `C R TTT SSS` (RGB8 0x0B, RGBW8 0x1B) @2, id 1 @3, offset u32 big-endian @4, length u16 big-endian @8, 10 B header (14 with timecode), port 4048 | PASS |

**Hardening:** the engine used the raw ULID bits of the project id as the sACN CID, so the result was not a valid RFC 4122 UUID (E1.31 §5.6 requires one). `lux-engine/src/compile.rs` now derives a stable version-8 UUID from the project id (`sacn_cid_for_project`), and a unit test checks the variant, version and stability.

## 4. Unified M0 scope audit (errata)

| # | Item | Status | Evidence |
|---|---|---|---|
| 1 | Workspace and CI on Linux/macOS/Windows; exactly the M0 crates | PARTIAL | All 12 M0 crates are present and none of lux-api/io/ai/studio exist. `ci.yml` runs fmt, plus clippy, test and zero-alloc on all three OSes. CI itself was not observed running. macOS and Windows were checked only by cross-target clippy (no link or run). |
| 2 | lux-core: Id/IdGen, MonoNs/FrameIndex/Beats, System/VirtualClock, hybrid sleep, ThreadClass with SCHED_FIFO plus nice fallback, rt_log!, FixedRing, alloc guard | PASS | 56 unit and 5 integration tests. Promotion was degraded (no CAP_SYS_NICE) and logged, as designed. |
| 3 | Threads: Control, Render, rayon pool, Output, Supervisor only | PASS | `engine.rs` spawns Render, which runs inside the pool, plus Output, Supervisor and the rt-log drainer. Control is the main thread. |
| 4 | Loader: directory subset, imbl Document, SchemaTag major check | PASS | lux-model `tests/load.rs` (14 tests, covering E0822/E0823/W0821) |
| 5 | Stage: Line/Matrix, PixelTable, selections, PatchTable (Seq/Abs/PortNative, nulls, reverse, Gap), layout_json | PASS | lux-stage has 42 unit tests, including bijection, P1–P5 and oracle proptests, plus a golden layout. |
| 6 | Graph: PortType subset, graph@1.0.0, registry, minimal compiler, Rasterize, CPU VM, ParamBlock from slots, StateStore via ShowSwap, catch_unwind Black | PASS | lux-graph compiler tests; lux-render `fault.rs` and `random_graphs.rs` |
| 7 | Built-in nodes (about 15 listed) | PASS | 18 node types; catalogue test plus 19 per-node goldens |
| 8 | Mixer: 2 tracks, strip opacity/intensity/mute/blend ×5, master intensity, Clear/EvalTrack/Composite/MasterOut, zero-alloc | PASS | lux-mixer 18 unit tests plus `zero_alloc.rs` |
| 9 | Transport (lux-show, single owner), Internal source, Play/Stop via CLI, TimeInfo | PASS | lux-show 10 tests including the T1 proptest; `--play` works live |
| 10 | Compile and swap: CompiledShow, ArcSwap plus swap ring plus epoch ack, SetSlot ring | PASS | lux-engine `lifecycle.rs` republishes epoch 2 with slot carry |
| 11 | Colour pass chain, RGBW W extraction, ReceiverGamma, 8-bit pack and order | PASS | lux-color 14 tests; e2e DDP RGBW bytes R51 G0 B102 W51 |
| 12 | Output: ArtDmx+ArtSync, sACN (+sync, terminate ×3), DDP push; 5 ICs, 170/128, nulls, reverse, E0401–E0403, E0410; TimerQueue, FreeRun/FrameLocked, Burst, armed/blackout, sendmmsg/send_to, static iface by IP; IC db and max_hz | PASS | `plan_compile.rs` and scheduler tests, plus the live captures in §2 |
| 13 | CLI: run flags, render-frames, SIGINT/SIGTERM graceful, SIGUSR1 blackout, 5 s stats | PASS | §2 live runs; telemetry lines logged every 5 s |
| 14 | lux-recv: Art-Net, sACN with multicast join, DDP; terminal and PNG | PASS | §2 (unicast, multicast and sync all exercised) |
| 15a | Golden packets **tshark-checked** | PARTIAL | tshark is not available, and the protocols agent's install attempt was denied. The goldens were instead cross-checked against the standards by code review and by the independent Python field parser on live traffic (§3). No pcap fixtures exist. |
| 15b | Decoder round-trips; bijection and PixelTable proptests; patch tests; §5.5 blend goldens; node panic injection; compiler-never-panics; demo load | PASS | See the crate test suites |
| 15c | Two-track golden frame end to end through lux-recv | PASS | `lux-engine/tests/e2e_golden.rs` runs the live engine over loopback through lux-recv's decoder and Assembler. It runs in-process, not through the binary; the binary path was exercised manually in §2. |
| 15d | Blocking CI zero-alloc test covering render, mixer, colour and output | PASS | `lux-engine/tests/zero_alloc.rs` (debug and release). Gap closed in this review: see §5. |

## 5. Spine §14.1 exit criteria

| Criterion | Status |
|---|---|
| Builds and tests pass in CI on all three OSes | PARTIAL: Linux verified; macOS and Windows compile-checked only |
| Encoders pass the golden-packet tests | PASS (not tshark-checked, see 15a) |
| Demo loads, compiles to CompiledShow and renders on the CPU | PASS |
| Streams paced to **real hardware** and to lux-recv; two-track golden frame matches end to end | PARTIAL: lux-recv PASS; real hardware not available in this environment |
| `render-frames` deterministic on the VirtualClock | PASS (sha256-identical reruns) |
| Steady-state zero-allocation test green | PASS |
| Graceful shutdown (black plus sACN terminated) | PASS (captured: black frame plus 3× terminated per universe) |

## 6. RT-safety review (Render and Output loops)

I reviewed `lux-engine/src/render.rs`, `output_thread.rs`, `lux-output/src/scheduler.rs`, `net.rs` and `frame.rs`, and the `rt_log` push path.

* **Render tick.** Preallocated event `Vec` (capacity 4096, cleared, never grown); swap by `mem::swap`/`mem::take`; retirement through the rtrb ring with a fixed overflow (a bounded leak rather than dropping on the RT thread); frame-bus `Arc<OutputPlan>` replacement is a refcount change only, because Control holds the old show in its graveyard. No locks and no I/O.
* **Output loop.** Fixed-capacity TimerQueue; `sendmmsg(MSG_DONTWAIT)` with stack-only `mmsghdr`/`iovec`/`sockaddr_storage` arrays (about 14 KiB); EAGAIN/ENOBUFS are counted, never retried in a blocking way. The only allocation sites are behind `rt_unchecked!` and are audited one-off paths: the fallback package build, and more than 4 unretired packages.
* **Fixed in this review: Output retirement.** `hand_back_retired` used `take_retired()`, which allocates a `Vec` on the Output thread at every epoch swap, inside `rt_unchecked!`. When the ring was full it also dropped the package (sockets and buffers) on the Output thread. I added an additive, non-allocating API, `OutputScheduler::drain_retired(sink)`, which parks a package the sink rejects and retries it on the next poll. The Output thread now uses it, so neither path remains.
* **Fixed in this review: render-pool coverage gap.** `RtSection` counts per thread, so nothing measured allocations on rayon workers other than the caller. The new `lux-render/tests/pool_workers_zero_alloc.rs` puts every pool worker in a lifetime RT section and evaluates a 40,960-pixel stage split across 4 workers for 50 frames. The process-wide violation delta must be 0, and a control check confirms that worker allocations are counted. It passes in debug and release.
* `rt_log!` uses a `crossbeam` `ArrayQueue` of POD records with static formats. Formatting happens only on the drainer.

## 7. Remaining issues (honest list)

1. tshark-verified pcap goldens are not present (15a).
2. CI has not been observed running on macOS or Windows; only cross-target clippy was checked here. There is no hardware test.
3. A node panic on Render goes through the default panic hook, which locks stderr and allocates. This happens only on the fault path, and the `panic!` payload allocates anyway. A quiet RT panic hook would reduce the jitter.
4. `ControlEvent::SetRate` does not retime the Output scheduler's FrameLocked grid. Nothing sends it in M0.
5. Local diagnostic codes need reconciling with the spec: W01-RENDER-RATE, E01-*, W05-*/E05-*, E0400, W0425, I0441, E0450.
6. The sACN multicast loopback default is **on** (spec default: off) so that a local lux-recv works. Review this before using the engine on real installations.
7. Two engines running the same project share an sACN CID: it is derived per project, not per installation. This is acceptable in M0, which has no persisted engine config.

## 8. Changes made by this review

* `crates/lux-engine/src/compile.rs`: RFC 4122-valid, stable sACN CID (`sacn_cid_for_project`) plus a test.
* `crates/lux-output/src/scheduler.rs`: additive `OutputScheduler::drain_retired`, non-allocating.
* `crates/lux-engine/src/output_thread.rs`: the Output thread retires packages through `drain_retired`, with no allocation and no drop on Output.
* `crates/lux-render/tests/pool_workers_zero_alloc.rs`: new test for zero allocations on all pool workers.
* `crates/lux-core/src/clock.rs`: flaky proptest range fixed (test only).
