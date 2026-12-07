# Running LuxGraph (M0)

This page covers how to build the workspace, run the `examples/first-light` demo, watch it with
the `lux-recv` virtual receiver, and what every `lux-engine` flag does. For the crate map and
cross-crate contracts, see [`M0-interfaces.md`](M0-interfaces.md).

## 1. Build

You need a stable Rust toolchain (MSRV 1.88; `rust-toolchain.toml` selects `stable`).

```sh
cargo build --release -p lux-engine -p lux-recv
# binaries: target/release/lux-engine, target/release/lux-recv
```

To run the checks CI runs:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p lux-engine --test zero_alloc   # the blocking steady-state zero-allocation gate
```

## 2. The demo project: `examples/first-light`

| Part | What it is |
|---|---|
| Roofline | Line prop, 300 RGB pixels (WS2811), 9 m, tags `roofline`, `line` |
| Matrix | 32 × 16 serpentine matrix (2 strings × 256 nodes, 8 strands per string), tag `matrix` |
| Controller 1 | **sACN** unicast to `127.0.0.1`, roofline on universes 1–2 |
| Controller 2 | **Art-Net** (with ArtSync) to `127.0.0.1`, matrix string 1 (GRB) on universes 10–11, sourced from `127.0.0.2` |
| Controller 3 | **DDP** to `127.0.0.1`, matrix string 0 (one 768-byte packet with push) |
| Track 1 | `Rainbow chase`: rainbow along x, with a warm chase per strand Screen-blended on top. Track blend Add. |
| Track 2 | `Matrix sparkle`: sparkle masked to the `matrix` tag. Track blend Screen at 90 % opacity. |

It renders at 40 Hz at 120 BPM (`project.json`).

**Why `127.0.0.2`?** An Art-Net sender binds UDP port 6454 as its source port (04 §11.1). A
receiver on the same host also needs 6454. Binding the engine's Art-Net socket to `127.0.0.2`
lets both share the port: the engine owns `127.0.0.2:6454`, and `lux-recv` takes
`0.0.0.0:6454`, which receives the datagrams sent to `127.0.0.1`. Linux routes all of
`127.0.0.0/8` to loopback. On macOS, first add the alias:
`sudo ifconfig lo0 alias 127.0.0.2`. Otherwise the Art-Net controller is reported with E0450
and skipped, and the other two controllers keep running. Against real hardware, set
`output.interface` to your lighting NIC instead.

Check the project:

```sh
target/release/lux-engine validate --project examples/first-light --list-params
```

This prints every diagnostic, the summary line (`812 pixels, 2 graph(s), 3 device(s),
4 universe(s), …`) and, with `--list-params`, every live parameter path that `--set` accepts.
The exit status is 1 if there are errors, or warnings with `--strict`.

## 3. Watch it with the virtual receiver

`lux-recv` needs the receiver layout (`layout_json`, 03 §19) of the show. Export it first:

```sh
target/release/lux-engine validate --project examples/first-light \
    --export-layout /tmp/first-light-layout.json
```

Terminal 1, the receiver (listens on Art-Net 6454, sACN 5568 with multicast join, and DDP 4048):

```sh
target/release/lux-recv --layout /tmp/first-light-layout.json --term
# or write spatial PNGs:  --png /tmp/frames --frames 100
```

Terminal 2, the engine. Output is armed, so packets go out, and the transport plays:

```sh
target/release/lux-engine run --project examples/first-light --arm --play
```

`run --export-layout FILE` writes the same layout at start. Change a live value at boot:

```sh
target/release/lux-engine run --project examples/first-light --arm --play \
    --set /master/intensity=0.5 \
    --set /tracks/01JFG000000000000000TR0002/mixer/blend='"Add"'
```

Stop with **Ctrl-C** (SIGINT) or SIGTERM. The engine stops gracefully: it sends one black frame
per device, sACN stream-terminated ×3 per universe, and a final sync, then exits. A second
SIGINT/SIGTERM during shutdown forces exit status 70. **SIGUSR1** (Unix) toggles blackout:

```sh
kill -USR1 $(pgrep -x lux-engine)
```

Every 5 s the engine logs two summary lines through `tracing`. `render` gives fps, late and
degraded frames, mean and max CPU per tick, wake lateness, and events. `output` gives packets
per second, kbit/s, device frames, errors, late and EAGAIN sends, stale frames, and the active
epoch. Any allocation on an RT thread also produces a warning.

## 4. Offline rendering

`render-frames` runs the same Render tick on a virtual clock, as fast as the CPU allows, without
touching the network:

```sh
target/release/lux-engine render-frames --project examples/first-light \
    --frames 200 --play --out /tmp/first-light-frames
```

It writes into `--out`:

* `layout.json`: the receiver layout.
* `frame_NNNNNN.png`: a spatial preview of the master frame (front view, sRGB). `--size`
  sets the PNG size.
* `frame_NNNNNN.bin`: the encoded wire bytes of all devices for that frame, which is the arena
  the Output thread sends from.
* `devices.json`: where each device's bytes sit in the `.bin` files (`payload: [start, end)`),
  with protocol, destination and packet count.

`--format png|raw|both` (default `both`) chooses which per-frame files are written.

## 5. `lux-engine` reference

Global flag: `--log FILTER` (or `LUX_LOG`), a `tracing` filter such as
`info,lux_output=debug`. The default is `info`.

| Command | Flag | Meaning |
|---|---|---|
| `run`, `render-frames` | `--project DIR` | Project directory (required) |
| | `--hz HZ` | Render rate; overrides `project.json` `settings.render_hz`. Rates outside 1–1000 Hz are clamped, with W01-RENDER-RATE |
| | `--bpm BPM` | Tempo; overrides `settings.bpm` |
| | `--play` | Start the transport playing (otherwise it is stopped at beat 0) |
| | `--set PATH=VALUE` | Live value at boot, repeatable. VALUE is JSON (`0.5`, `true`, `[1,0,0]`, `"Add"`). Bare words are taken as strings. It goes to Render as `ControlEvent::SetSlot { source: Script }` |
| | `--threads N` | Render pool workers (0 = available cores − 2, at least 1) |
| `run` | `--arm` | Arm output. Disarmed, nothing is sent |
| | `--export-layout FILE` | Write `layout_json` at start |
| | `--duration SECS` | Stop by itself after SECS (graceful), for scripted runs |
| `render-frames` | `--frames N` | Number of frames (default 1) |
| | `--out DIR` | Output directory (created) |
| | `--format png\|raw\|both` | Per-frame files |
| | `--size PX` | PNG size (default 512) |
| `validate` | `--project DIR`, `--hz HZ` | Load and compile |
| | `--list-params` | Print every live parameter path with kind, range and document value |
| | `--export-layout FILE` | Write `layout_json` |
| | `--strict` | Fail on warnings too |

Live parameter paths (M0) are listed below; `validate --list-params` prints the exact ones.

* `/master/intensity`
* `/tracks/{track}/mixer/{opacity|intensity|blend|mute}`. `blend` takes `Normal`, `Add`,
  `Multiply`, `Screen` or `Max`.
* `/tracks/{track}/clips/{clip}/graph/nodes/{node}/params/{key}`
* `/outputs/{controller}/brightness` and `/outputs/{controller}/ports/{index}/brightness`

Environment variables:

* `LUX_LOG`: the log filter, same as `--log`.
* `LUX_RT_ABORT=1`: abort on the first heap allocation inside an RT section. Use it to find RT
  violations during development.

## 6. Threads (M0)

| Thread | Class | Role |
|---|---|---|
| main (Control) | normal | Loads the project, runs the synchronous full compile, publishes the epoch (ArcSwap plus swap ring), resolves `--set`, drops retired parts after the epoch ack, logs telemetry every 5 s |
| `lux-render-main`, which runs the render loop on one pool worker | RT (SCHED_FIFO, or the nice fallback) | Fixed-grid pacing. Tick order per errata E19: swap → transport → events → graphs + mixer → colour → publish |
| `lux-render-*` pool workers | RtPool | Parallel graph evaluation for large stages |
| `lux-output` | RtHighest | TimerQueue, FreeRun/FrameLocked timing, Burst pacing, `sendmmsg` on Linux, sync packets, shutdown sends |
| `lux-supervisor` | RtHighest | Heartbeat stall logging (M0: logging only) |
| rt-log drainer | low | Forwards `rt_log!` records to `tracing` |

On Linux, the RT classes need `CAP_SYS_NICE` (or an `rtprio` limit) for SCHED_FIFO. Without it,
the engine falls back to `nice` and logs the degraded promotion. It runs either way.
