# Running LuxGraph (M0 + M1)

This page covers how to run the app (engine + Studio in the browser), build the workspace, run
the `examples/first-light` demo and the `examples/neon-garden` M1d showcase, watch them with the
`lux-recv` virtual receiver, and what every `lux-engine` flag does. For the crate map and
cross-crate contracts, see [`M0-interfaces.md`](M0-interfaces.md) and
[`M1d-interfaces.md`](M1d-interfaces.md).

## 0. Run the app

```sh
pnpm install   # once (one lockfile at the repo root)
pnpm app       # builds the Studio, then: cargo run --release -p lux-engine -- studio --open
```

`pnpm app` is `pnpm -C apps/studio build && cargo run --release -p lux-engine -- studio --open`;
arguments are passed on to `studio` (`pnpm app --project ~/shows/tonight --port 0`). Run the
two steps yourself to skip the rebuild when the Studio has not changed.

`lux-engine studio` starts the serving engine and serves the Studio web build on the same
port, prints the URL (`http://127.0.0.1:7700/`) and, with `--open`, opens it in the default
browser. The page connects by itself: no token to copy (see §8). Faders, undo/redo
(Ctrl+Z / Ctrl+Shift+Z) and **Save** work against the real project.

- Without `--project`, the default project `<data_dir>/projects/first-light` is used. The first
  launch creates it from the First Light example compiled into the binary; later launches
  reopen it with your saved edits. `<data_dir>` is `$LUXGRAPH_DATA_DIR`, else
  `$XDG_DATA_HOME/luxgraph` (`~/.local/share/luxgraph`) on Linux,
  `~/Library/Application Support/LuxGraph` on macOS, `%APPDATA%\LuxGraph` on Windows.
- `--project DIR` opens `DIR`, or creates a new empty project there if it does not exist.
- Output stays disarmed until you arm it in the Studio (or pass `--arm`).
- For a single self-contained binary, build with the Studio embedded:
  `pnpm -C apps/studio build && cargo build --release -p lux-engine --features embed-studio`
  (the build fails with a clear message if `apps/studio/dist` has not been built;
  `LUX_STUDIO_DIST=DIR` embeds another build).

| `studio` flag                                                                    | Meaning                                                                                                  |
| -------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------- |
| `--project DIR`                                                                  | Project to open or create (default: the default project above)                                           |
| `--port N`                                                                       | Loopback port (default 7700; `0` picks a free one)                                                       |
| `--bind ADDR:PORT`                                                               | Serve on another address instead, e.g. `0.0.0.0:7700` for tablets on the LAN (they pair with a code, §8) |
| `--open`                                                                         | Open the URL in the default browser                                                                      |
| `--studio-dir DIR`                                                               | Serve this Studio build instead of the discovered one                                                    |
| `--allow-host HOST`, `--allow-origin ORIGIN`, `--no-local-pairing`               | Network access, see §8                                                                                   |
| `--arm`, `--play`, `--hz`, `--bpm`, `--safe-mode`, `--force-unlock`, `--threads` | As for `run`                                                                                             |
| `--sidecar`                                                                      | Desktop shell mode: API only (no web UI, no browser, no launch link); the desktop app uses it            |

**Which Studio build is served**, first match wins:

1. `--studio-dir DIR` (it must contain `index.html`, else the engine exits with an error);
2. the build embedded with `--features embed-studio`;
3. `apps/studio/dist` in a source checkout, found by walking up from the executable
   (`target/release/lux-engine` → the workspace) and then from the current directory.

`studio` refuses to start without a build and says how to make one. `run --web-ui` uses the
same discovery but only warns; `run --studio-dir DIR` also serves a build. Every other `run`
keeps answering `/` with a short "no Studio here" message.

**Developing the Studio against the engine** (hot reload). Run the engine and the Vite dev
server side by side:

```sh
cargo run -p lux-engine -- studio            # terminal 1: engine on 127.0.0.1:7700
pnpm -C apps/studio dev                      # terminal 2: http://localhost:5173/
```

The dev server proxies `/ws` (WebSocket) and `/api` to the engine (`apps/studio/vite.config.ts`),
so the page finds the engine on its own origin, exactly as when the engine serves the build:
it connects by itself with a local session (§8; the proxy keeps the `Host` header, so the
same-origin rule holds). Another engine address: `LUX_ENGINE_URL=http://127.0.0.1:7701 pnpm -C
apps/studio dev`. `vite preview` never proxies.

**The real-engine end-to-end suite** (`apps/studio/tests/real`, Playwright project `real`):

```sh
pnpm e2e:real    # = cargo build -p lux-engine -p lux-recv && pnpm -C apps/studio e2e:real
```

Each test starts `lux-engine studio --port 0 --studio-dir apps/studio/dist` on a temporary copy
of `examples/first-light`, with every per-user directory (runtime, data, config) redirected into
a temporary folder, and finds the port in the runtime file (§7). The tests drive the Studio in
Chromium and check the engine side with a scripted client (`doc.get`, and the `pixels` stream
decoded with the Studio's LXB1 decoder): auto-connect, the project and its controllers, fader
gestures (live pixels, one undo step), undo/redo from the palette and the keyboard, save and
reopen, a second tab following live, engine crash and clean restart with reconnect, the Vite dev
proxy, and the UDP output received by `lux-recv` after arming from the Studio. The M1c editors are
covered against the same engine (§11): the stage editor, the live 3D preview, the patching UI on
the wire, Perform/Show, and the node editor (`graph.spec.ts`, `graph-editor.spec.ts`): the
"Rainbow chase" track graph opened from Perform, a palette node wired through an auto converter,
params of five kinds, live `node_tap` thumbnails, the master output going black and back with
undo/redo, a subgraph entered and edited, a graph preset saved and recalled, save, reopen and an
engine restart, and ≤ 8 tap streams for 12 visible nodes. The M1c A2 specs add the 07 §27.6 exit
tests 1 and 3–7 (`a2.spec`, `perform.spec`) and clip launch with live meters and clip thumbnails
(`clips.spec`, on `examples/neon-garden`, once with `--gpu off` and once on the GPU backend). The
M1c B3 specs cover the WGSL shader editor (`shader-editor.spec`: the three palette templates
reflect clean, a typed edit auto-applies; `shader-live.spec`, GPU backend: an Image shader from
the palette, an error after non-ASCII text squiggled at its exact UTF-16 column with gutter,
hover and problems list, the fix applied with its `Level` param appearing in the inspector, the
roofline turning green on the pixel stream, in the Stage viewport and on the wire, the param
driving it, a version the GPU rejects (E0707) keeping the last good program lit under the
"Last good version running" banner, undo/redo, save and reopen). The
socket-drop tests put a small WebSocket proxy (`fixtures/wsProxy.ts`) between the Studio and the
engine. They run one at a time (fixed UDP ports). `LUX_ENGINE_BIN` / `LUX_RECV_BIN` select other
binaries (default `target/debug/`). The GPU runs use `--gpu auto` and fall back to the CPU without
an adapter; `LUX_REQUIRE_GPU=1` makes them use `--gpu require`, so they fail instead. CI runs the
suite in the `studio-real` job, which installs lavapipe and sets `LUX_REQUIRE_GPU=1`.

### The desktop app (Tauri, M1c-B3)

The desktop app (`apps/studio/src-tauri`, its own Cargo workspace) wraps the same Studio build
in a native window and runs the engine for you: it attaches to an engine already running for
this user (found through the runtime file, §7), or starts `lux-engine studio --sidecar --port 0`
next to itself, restarts it after a crash (1 s, 2 s, 4 s; more than 3 restarts in 120 s → it
stops and says why), and connects with the engine's owner token (no pairing on this machine).

```sh
# Linux needs WebKitGTK: libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libsoup-3.0-dev
pnpm -C apps/studio tauri:dev          # stage the engine sidecar, then `tauri dev` (Vite + hot reload)
pnpm -C apps/studio tauri:build        # release engine + release app bundle (.deb/.rpm/.AppImage, .app/.dmg, NSIS/MSI)
pnpm -C apps/studio tauri:smoke        # headless launch checks (xvfb-run on Linux without a display)
```

Installers, their verification, CI release builds, versions and signing:
[`PACKAGING.md`](PACKAGING.md).

Running it by hand, step by step (Linux shown; macOS and Windows are the same without the
apt line):

```sh
sudo apt-get install -y libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libsoup-3.0-dev \
  libjavascriptcoregtk-4.1-dev xvfb xauth                       # once
export CARGO_TARGET_DIR=$PWD/target                             # every cargo command
pnpm install && pnpm -C apps/studio build                       # the Studio build the app embeds
node apps/studio/src-tauri/scripts/stage-engine.mjs             # build + stage lux-engine as the sidecar
cd apps/studio/src-tauri
cargo run --features custom-protocol                            # the app: spawns or attaches to an engine
cargo run --features custom-protocol -- ~/shows/tonight         # …with a project
```

`--features custom-protocol` embeds `dist/` (rebuild it after Studio changes). Without the
feature a debug build loads the Vite dev server (`build.devUrl`, http://localhost:5173) and,
with none running, shows "Could not connect to localhost"; `pnpm tauri:dev` starts both.

**Spawn or attach.** With no engine running for this user, the app starts its own (chip
"Engine: running", popover "Connected to the engine."). To try attach mode, start an engine
first (`cargo run -p lux-engine -- studio`) and then the app: it finds the runtime file
(`engine-<port>.json`, §7), connects with its owner token, shows "Engine: attached" ("Connected
to an engine that was already running."), never restarts that engine and never stops it when
quitting.

**Crash and restart.** Kill the app's engine (`kill -9 <pid>` with the pid from the chip
popover, or Task Manager on Windows): the chip counts the restart down ("Engine: restarting
1/3 in 1 s"),
a new engine starts on a new port and the window reconnects to it with its new owner token;
the document reloads from the engine (unsaved edits live in the engine's autosave). Three
crashes within 120 s stop the restarts: the failure screen shows the reason and the log, with
**Start the engine** and **Start in safe mode**.

**Quit with the show running.** Arm the outputs (or start the transport) and close the window
(or Ctrl/Cmd+Q, File ▸ Quit): the Studio's dialog lists what is live with **Quit Studio, keep
show running** focused. Keep: the app exits and the engine keeps sending (the next launch
attaches to it); Stop: the engine shuts down cleanly first. With nothing live the app stops
its own engine without asking. A page that does not answer within 5 s gets the native dialog
with the same choices.

**Automated** (`node apps/studio/src-tauri/scripts/smoke.mjs [scenario …]`, CI job `desktop`
on Linux under Xvfb, macOS and Windows): the real app with the real engine in throwaway
directories, one scenario at a time:

| Scenario | Checks |
|---|---|
| `spawn` | the app spawns the engine, the Studio connects with the owner token and loads the document; on exit the engine is stopped |
| `attach` | an engine started first is attached through its runtime file (not as owner); after the app exits it is still running |
| `restart` | the engine is `SIGKILL`ed after the first session; the app restarts it (new pid) and the Studio reconnects to the new process |
| `quit-keep` | the engine runs armed (`--arm`); a quit request brings up the Studio's quit dialog listing "Outputs are armed." (not the native fallback); "Quit Studio, keep show running" exits 0 and the engine keeps running |
| `quit-stop` | the same dialog; "Stop engine and quit" exits 0 and the engine is gone |

`cargo test` in `apps/studio/src-tauri` adds the sidecar manager against the real engine binary
(spawn, kill → restart with a new pid and token, `sys.shutdown`, attach without ever restarting,
stale runtime files, crash loop → failed, project locked) and the quit-flow state machine.

**Checked by hand only** (no automation drives native UI here): the native menu bar (each item
runs its Studio command; macOS app menu), the native quit dialog of a hung page, single
instance (a second launch focuses the first window; needs a D-Bus session on Linux), window
size and position restored on the next launch. The installers of `tauri:build` are installed
and launch-checked by `scripts/bundle-check.mjs` (CI workflow "Desktop bundles",
[`PACKAGING.md`](PACKAGING.md) §3).

All cargo builds share the target dir: `CARGO_TARGET_DIR=<repo>/target`.
`tauri:stage-engine` (`src-tauri/scripts/stage-engine.mjs [--release] [--target T]`) builds
`lux-engine` and copies it to `src-tauri/binaries/lux-engine-<target-triple>`, which
`tauri-build` requires even for `cargo build`/`clippy` of the desktop workspace
(`--target universal-apple-darwin` stages a lipo'd universal engine; PACKAGING.md §1).

- **Project:** the first non-flag argument (`lux-studio ~/shows/tonight`) or
  `LUX_STUDIO_PROJECT`; else the engine's default project.
- **Engine chip** (status bar): running / starting / restarting n of 3 with a countdown /
  stopped / failed / remote. Its popover shows the pid, project and address, **Restart**,
  **Restart in safe mode** and the engine log (the last 200 lines; logs are kept in
  `<app log dir>/engine/`, the newest 10).
- **Quitting with the show running:** with outputs armed or the transport playing, the Studio
  asks: **Quit Studio, keep show running** (default; the engine keeps running and the next
  launch attaches to it), **Stop engine and quit**, or Cancel. With nothing live, the engine it
  started is stopped. An engine it did not start is never stopped by quitting.
- **Remote engines:** "Connect to another engine…" (or the connection dialog) pairs with a
  code; the pairing request goes through the app.
- **Native menus** run the same Studio commands as the palette and the shortcuts.
- **Environment:** `LUX_ENGINE_BIN` (engine to start), `LUX_STUDIO_LOG` (log filter, e.g.
  `debug`), `LUX_STUDIO_SMOKE=1` and `LUX_STUDIO_SMOKE_SCENARIO` (smoke builds only).

## 1. Build

`rust-toolchain.toml` pins Rust 1.97.0 (MSRV `rust-version = "1.88"` in `Cargo.toml`).

```sh
cargo build --release -p lux-engine -p lux-recv
# binaries: target/release/lux-engine, target/release/lux-recv
```

To run the checks CI runs:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo +stable clippy --workspace --all-targets -- -D warnings   # newest stable (non-blocking in CI)
LUX_REQUIRE_GPU=1 cargo test --workspace --all-targets --locked  # Linux with lavapipe, see §9
cargo test --workspace --doc --locked
cargo test --release -p lux-engine --test zero_alloc   # the blocking steady-state zero-allocation gate
pnpm -C apps/studio lint && pnpm -C apps/studio typecheck && pnpm -C apps/studio test
```

The protocol and node-descriptor TypeScript bindings (`apps/studio/src/gen/proto.ts`,
`nodes.ts`) are generated from the Rust types. `cargo test -p lux-api --test generated` fails
when they are stale; regenerate them with `LUX_UPDATE_GEN=1 cargo test -p lux-api --test
generated`.

## 2. The demo project: `examples/first-light`

| Part         | What it is                                                                                                    |
| ------------ | ------------------------------------------------------------------------------------------------------------- |
| Roofline     | Line prop, 300 RGB pixels (WS2811), 9 m, tags `roofline`, `line`                                              |
| Matrix       | 32 × 16 serpentine matrix (2 strings × 256 nodes, 8 strands per string), tag `matrix`                         |
| Controller 1 | **sACN** unicast to `127.0.0.1`, roofline on universes 1–2                                                    |
| Controller 2 | **Art-Net** (with ArtSync) to `127.0.0.1`, matrix string 1 (GRB) on universes 10–11, sourced from `127.0.0.2` |
| Controller 3 | **DDP** to `127.0.0.1`, matrix string 0 (one 768-byte packet with push)                                       |
| Track 1      | `Rainbow chase`: rainbow along x, with a warm chase per strand Screen-blended on top. Track blend Add.        |
| Track 2      | `Matrix sparkle`: sparkle masked to the `matrix` tag. Track blend Screen at 90 % opacity.                     |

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

- `layout.json`: the receiver layout.
- `frame_NNNNNN.png`: a spatial preview of the master frame (front view, sRGB). `--size`
  sets the PNG size.
- `frame_NNNNNN.bin`: the encoded wire bytes of all devices for that frame, which is the arena
  the Output thread sends from.
- `devices.json`: where each device's bytes sit in the `.bin` files (`payload: [start, end)`),
  with protocol, destination and packet count.

`--format png|raw|both` (default `both`) chooses which per-frame files are written.

## 5. `lux-engine` reference

Global flag: `--log FILTER` (or `LUX_LOG`), a `tracing` filter such as
`info,lux_output=debug`. The default is `info`.

| Command                | Flag                              | Meaning                                                                                                                                                                             |
| ---------------------- | --------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `run`, `render-frames` | `--project DIR`                   | Project directory (required)                                                                                                                                                        |
|                        | `--hz HZ`                         | Render rate; overrides `project.json` `settings.render_hz`. Rates outside 1–1000 Hz are clamped, with W01-RENDER-RATE                                                               |
|                        | `--bpm BPM`                       | Tempo; overrides `settings.bpm`                                                                                                                                                     |
|                        | `--play`                          | Start the transport playing (otherwise it is stopped at beat 0)                                                                                                                     |
|                        | `--set PATH=VALUE`                | Live value at boot, repeatable. VALUE is JSON (`0.5`, `true`, `[1,0,0]`, `"Add"`). Bare words are taken as strings. It goes to Render as `ControlEvent::SetSlot { source: Script }` |
|                        | `--threads N`                     | Render pool workers (0 = available cores − 2, at least 1)                                                                                                                           |
|                        | `--gpu off\|auto\|require`        | Render backend (M1d, see §9). Default `auto` for `run` and `studio`, `off` for `render-frames`                                                                                      |
| `run`                  | `--arm`                           | Arm output. Disarmed, nothing is sent                                                                                                                                               |
|                        | `--export-layout FILE`            | Write `layout_json` at start                                                                                                                                                        |
|                        | `--duration SECS`                 | Stop by itself after SECS (graceful), for scripted runs                                                                                                                             |
| `render-frames`        | `--frames N`                      | Number of frames (default 1)                                                                                                                                                        |
|                        | `--out DIR`                       | Output directory (created)                                                                                                                                                          |
|                        | `--format png\|raw\|both`         | Per-frame files                                                                                                                                                                     |
|                        | `--size PX`                       | PNG size (default 512)                                                                                                                                                              |
| `validate`             | `--project DIR`, `--hz HZ`        | Load and compile                                                                                                                                                                    |
|                        | `--list-params`                   | Print every live parameter path with kind, range and document value                                                                                                                 |
|                        | `--export-layout FILE`            | Write `layout_json`                                                                                                                                                                 |
|                        | `--strict`                        | Fail on warnings too                                                                                                                                                                |
| `studio`               | see §0                            | Engine + Studio web app on one port                                                                                                                                                 |
| `run`, `studio`        | `--allow-host HOST`               | Also accept this `Host` name (repeatable, §8)                                                                                                                                       |
|                        | `--allow-origin ORIGIN`           | Also accept browser pages from this origin (repeatable, §8)                                                                                                                         |
|                        | `--studio-dir DIR`                | Serve the Studio build in DIR at `/`                                                                                                                                                |
|                        | `--no-local-pairing`              | Never grant local browser sessions; browsers pair with a code                                                                                                                       |
| `run`                  | `--web-ui`                        | Serve the discovered Studio build at `/` (§0)                                                                                                                                       |
| `pair`                 | `--role R`, `--name N`, `--ttl S` | Print a single-use pairing code for a new device (§8); `--port`, `--url`, `--token` select the engine as for `ctl`                                                                  |

Live parameter paths are listed below; `validate --list-params` prints the exact ones.

- `/master/intensity`, `/master/flash`, `/master/ftb` (fade to black)
- `/tracks/{track}/mixer/{opacity|intensity|blend|mute|solo}` and `/tracks/{track}/flash`.
  `blend` takes the 05 §5.3 modes (`Normal`, `Add`, `Multiply`, `Screen`, `Max`, `Min`,
  `Subtract`, `Difference`, `Overlay`, `SoftLight`, `HardLight`, `Exclusion`, `Mask`,
  `InverseMask`, `AlphaMask`, `Htp`, `Ltp`).
- `/tracks/{track}/mixer/send/{bus}`: send amount; `/buses/{bus}/mixer/…` as for tracks.
- `/tracks/{track}/session/slot`: the clip-slot launcher of a track with clip slots
  (`0` = stop, `n` = launch slot `n − 1`, quantized by `launch_quantize`).
- `/tracks/{track}/inserts/{insert}/{bypass|mix}`, `/buses/{bus}/inserts/{insert}/…`,
  `/master/inserts/{insert}/…`: insert effects (05 §3.4).
- `/tracks/{track}/clips/{clip}/graph/nodes/{node}/params/{key}`: clip graphs. Inserts use
  `{/tracks/{t} | /buses/{b} | /master}/inserts/{i}/graph/nodes/…`. Nodes inside a subgraph
  have derived ids (`hash(host, inner)`, `lux_model::doc::graph::derived_node_id`).
- `/outputs/{controller}/brightness` and `/outputs/{controller}/ports/{index}/brightness`

Environment variables:

- `LUX_LOG`: the log filter, same as `--log`.
- `LUX_RT_ABORT=1`: abort on the first heap allocation inside an RT section. Use it to find RT
  violations during development.
- `LUX_GPU=0`: never open a GPU adapter (same as `--gpu off`).
- `LUX_GPU_BACKENDS`: restrict wgpu backends, e.g. `vulkan`, `metal`, `dx12`, `gl`.
- `LUX_REQUIRE_GPU=1` (tests only): a GPU test without an adapter fails instead of skipping.
- `LUX_SESSION_KEEP_S=N` / hidden flag `--session-keep-s N` on `studio` and `serve` (tests
  only, 1–3600, default 60 = 01 §10.9): how long a dropped session stays resumable. After it,
  `session.hello {resume}` answers `resumed: false` (resync) and the session's `seq` dedupe
  window and `session.set` settings are forgotten. Real e2e tests use a few seconds to prove
  the expiry path (M1c A2 test 5) without sleeping a minute.

## 6. Threads (M0)

| Thread                                                           | Class                                 | Role                                                                                                                                                                                    |
| ---------------------------------------------------------------- | ------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| main (Control)                                                   | normal                                | Loads the project, runs the synchronous full compile, publishes the epoch (ArcSwap plus swap ring), resolves `--set`, drops retired parts after the epoch ack, logs telemetry every 5 s |
| `lux-render-main`, which runs the render loop on one pool worker | RT (SCHED_FIFO, or the nice fallback) | Fixed-grid pacing. Tick order per errata E19: swap → transport → events → graphs + mixer → colour → publish                                                                             |
| `lux-render-*` pool workers                                      | RtPool                                | Parallel graph evaluation for large stages                                                                                                                                              |
| `lux-output`                                                     | RtHighest                             | TimerQueue, FreeRun/FrameLocked timing, Burst pacing, `sendmmsg` on Linux, sync packets, shutdown sends                                                                                 |
| `lux-supervisor`                                                 | RtHighest                             | Heartbeat stall logging (M0: logging only)                                                                                                                                              |
| rt-log drainer                                                   | low                                   | Forwards `rt_log!` records to `tracing`                                                                                                                                                 |

On Linux, the RT classes need `CAP_SYS_NICE` (or an `rtprio` limit) for SCHED_FIFO. Without it,
the engine falls back to `nice` and logs the degraded promotion. It runs either way.

## 7. Serving the API (M1a)

`run` with any of `--serve ADDR:PORT`, `--port N`, `--sidecar` or `--print-token` starts the
**serving engine** (`lux_engine::backend`). On top of the M0 threads it runs:

| Thread                    | Class  | Role                                                                                                                                                                                                   |
| ------------------------- | ------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| main (Control)            | normal | Owns the document, the undo log and command application (`ControlService`); answers API requests (C5); schedules compiles; installs epochs; republishes the readback at ≤ 30 Hz; batches journal lines |
| `lux-compiler`            | low    | Incremental show compiles (latest-wins, 33 ms gesture debounce). Value-only edits skip it (`SetDocValue` slot writes)                                                                                  |
| `lux-graveyard`           | low    | Drops retired epochs, output packages and released shows, never on Render / Output                                                                                                                     |
| `lux-preview`             | normal | Encodes `pixels` streams from the preview bus (LXB1 frames)                                                                                                                                            |
| `lux-persist`             | normal | Project lock and heartbeat, saves, autosave snapshots and the journal                                                                                                                                  |
| tokio runtime (`lux-api`) | normal | WebSocket / REST server, sessions, auth, `values` / `live.state` streams                                                                                                                               |

Ports and discovery:

- `--port 7700` serves on `127.0.0.1:7700` (the default port when only `--sidecar` or
  `--print-token` is given). `--port 0` picks a free port. `--serve 0.0.0.0:7700` serves on
  every interface (use tokens).
- WebSocket endpoint `ws://HOST:PORT/ws`, subprotocol `luxgraph.v1`. The first message must
  be `session.hello`.
- On bind the engine writes `<runtime_dir>/luxgraph/engine-<port>.json` (mode `0600`). It
  holds the port, the pid, the project and the **local owner token** (role `admin`). The
  runtime dir is `$XDG_RUNTIME_DIR` on Linux, `~/Library/Application Support/LuxGraph/run`
  on macOS and `%LOCALAPPDATA%\LuxGraph\run` on Windows. The file is removed on clean
  shutdown.
- `--sidecar` prints one JSON line on stdout once listening:
  `{"event":"listening","pid":…,"port":…,"url":"ws://127.0.0.1:…/ws","runtime_file":"…"}`.
  The token is never printed (read it from the runtime file). `--print-token` prints it.
- More tokens (other roles, remote devices) live in `<config_dir>/tokens.json`. Manage them
  with `lux-engine token create NAME --role operator`, `token list` and `token revoke NAME`.

Project service (serving engine only):

- The project lock is taken when the project opens. A second engine on the same project
  exits with code 4 unless `--force-unlock`.
- Every applied batch is appended to the autosave journal (`<project>/.autosave/`, flushed to
  the OS per batch, fsynced every second). A snapshot is written at open and every 60 s while
  the document changes.
- A clean shutdown (SIGINT / SIGTERM / `sys.shutdown`) writes the clean marker. After a crash
  or `kill -9`, the next `run` recovers the unsaved edits automatically (snapshot plus
  journal replay; `engine.status.dirty` is then true). Save with `project.save`.

`ctl` examples (they find the engine through the runtime file and use its owner token; pass
`--port`, `--url` or `--token` / `LUX_TOKEN` to override):

```sh
lux-engine run --project examples/first-light --port 7700 --arm --play &

lux-engine ctl sys.status
lux-engine ctl params.list
lux-engine ctl live.set '{"path":"/master/intensity","value":0.5}'
lux-engine ctl cmd.apply '{"seq":1,"commands":[{"kind":"set","args":{"path":"/project/name","value":"Tonight"}}]}'
lux-engine ctl undo
lux-engine ctl redo
lux-engine ctl doc.get '{"path":"/project/name"}'
lux-engine ctl project.save
lux-engine ctl output.blackout '{"on":true}'
lux-engine ctl sys.shutdown
```

A minimal WebSocket session (any client; the shape is the same in Studio):

```json
→ {"jsonrpc":"2.0","id":1,"method":"session.hello","params":{"protocol":{"major":1,"minor":0},
   "client":{"name":"me","version":"0","kind":"studio"},"auth":{"token":"<owner token>"},
   "features":["patches.v1","binary.v1"]}}
→ {"jsonrpc":"2.0","id":2,"method":"sub.add","params":{"topic":"doc.patch"}}
→ {"jsonrpc":"2.0","id":3,"method":"stream.open","params":{"kind":"pixels","rate_hz":30,"params":{"format":"rgb8"}}}
→ {"jsonrpc":"2.0","id":4,"method":"cmd.apply","params":{"seq":1,"commands":[
   {"kind":"stage","args":{"op":"add_prop","index":2,"prop":{"name":"Extra",
    "model":{"type":"Line","nodes":5,"length_m":0.5},"color_model":"Rgb"}}}]}}
← {"jsonrpc":"2.0","method":"doc.patch","params":{"rev":1,…}}
← binary LXB1 pixels frames (rgb8, sRGB-encoded master output), with the new epoch
```

`live.set` values go straight to Render (no compile, same epoch). Structural edits (props,
nodes, edges) recompile in the background and swap in at a frame boundary.

Exit codes of `run`: 0 clean, 3 bind failure, 4 project locked, 5 project cannot be loaded,
70 the engine kept failing after in-process restarts.

## 8. The Studio over HTTP, pairing and network access (M1)

**Static serving** (07 §2.3). Every path that is not `/ws` or under `/api/` is a Studio file:

- Correct `Content-Type` per extension; unknown extensions are `application/octet-stream`
  with `X-Content-Type-Options: nosniff`.
- `index.html` (and the SPA fallback) is `Cache-Control: no-cache` with an `ETag`
  (conditional requests get `304`). Files under `assets/` (Vite's content-hashed output) are
  `public, max-age=31536000, immutable`. Other files are `no-cache`.
- Client routes (`/graph/…`, any path whose last segment has no `.`) get `index.html`; a
  missing file (`/x.png`) is `404`, and unknown `/api/…` paths never fall back.
- Every response carries the headers of `vite.config.ts`: `Cross-Origin-Opener-Policy:
same-origin` and `Cross-Origin-Embedder-Policy: require-corp` (cross-origin isolation for
  `SharedArrayBuffer`), plus `Cross-Origin-Resource-Policy: same-origin`,
  `Referrer-Policy: no-referrer`, and on HTML a `Content-Security-Policy` and
  `X-Frame-Options: DENY`.
- Only `GET` and `HEAD` (`405` otherwise). Paths are percent-decoded once, strictly; `..`,
  hidden files (`.env`), backslashes, drive letters and control characters are refused, and a
  directory source re-checks that the resolved file is still inside the build directory
  (symlinks cannot escape).

**Who may connect.** The `Host` check (DNS-rebinding protection) accepts loopback names and IP
literals, plus every `--allow-host HOST` (repeatable). A browser `Origin` must be the engine's
own origin (`http://<Host>`, i.e. the page it served), one of the built-in local origins
(Tauri, `http://localhost:*`, `http://127.0.0.1:*`, `http://[::1]:*`), or an
`--allow-origin ORIGIN` (`http(s)://host[:port]`, `:*` for any port; repeatable). Both flags
work with `run` and `studio`. Example for a show network:

```sh
lux-engine studio --bind 0.0.0.0:7700 --allow-host foh.local
```

**How a browser gets a token** (01 §15.3). Tokens never appear in a URL, the server log or
`localStorage`.

1. _Local session._ The page the engine served calls `POST /api/v1/pair/local
{"device_name": "…"}`. The engine grants an `admin` session token (valid until the engine
   stops, never written to disk) only if all of these hold: the TCP peer is loopback, `Host`
   names loopback, `Origin` is exactly `http://<Host>`, `Sec-Fetch-Site` (when sent) is
   `same-origin`, and the connecting socket belongs to the same OS user as the engine (Linux:
   the socket's owner in `/proc/net/tcp{,6}`). Anything else gets `403` and pairs with a code.
   On platforms where the user check is not available yet (macOS, Windows), `studio` instead
   prints a launch link carrying a single-use code in the URL **fragment**
   (`http://127.0.0.1:7700/#pair=123456`, valid 10 minutes); fragments are never sent to a
   server. `--no-local-pairing` turns local sessions off everywhere.
2. _Pairing code._ `lux-engine pair [--role operator] [--name "FOH iPad"] [--ttl 120]` asks the
   running engine (`auth.pairing.start`, admin only) for a 6-digit, single-use code and prints
   it with the address to open. The device sends `POST /api/v1/pair {"code", "device_name"}`
   and receives a stored device token (in `<config_dir>/tokens.json`, revocable with
   `lux-engine token revoke NAME`). At most 16 codes are outstanding; a code is void after
   5 wrong guesses in total, and 10 failures from one address lock it out for 10 minutes
   (`429`). The lockout refuses codes and unknown tokens from that address; a valid token
   still connects, so another local process cannot lock the Studio out of its engine. A code can also authenticate one WebSocket session directly:
   `session.hello` with `"auth": {"pairing_code": "123456"}`.
3. _Owner token._ Scripts and `ctl` keep using the owner token from the runtime file.

**Topics and methods added for the Studio** (M1): the `devices` topic (`DevicesMsg`: each
output device's state (`Online`, `SendOnly`, `Degraded`, `Offline`, `Stale`, `Disabled`, `Unknown`) with reasons, packets/bytes/frames per
second, errors, would-block drops and late frames; sent on change and at most once a second
while counters move, and the latest value to every new subscriber), and
`project.list_recent` (newest first, from `<config_dir>/recent.json`; the engine records every
project it opens or saves).

## 9. GPU rendering (M1d)

The CPU backend is the reference and is always available. With `--gpu auto` (the default for
`run`) the engine opens a wgpu adapter at start; if none is found it logs
`I01-GPU-FALLBACK` and renders on the CPU. `--gpu require` exits with an error instead.
`--gpu off` (the default for `render-frames`, whose output must be bit-reproducible against
the M0 goldens) never touches the GPU.

On the GPU backend each clip and insert instance is compiled to WGSL kernels; the control part
of a graph (LFOs, envelopes, parameter math) still runs on the CPU every tick and is uploaded
with the frame. Feedback pairs run on the GPU too (their history restarts black after a
recompile; the CPU carries it). Also on the GPU (M1c-B1):

- Texture steps: `conv.field_to_tex` texel kernels write `rgba16float` storage textures (or,
  on adapters without them or with `LUX_GPU_NO_STORAGE_TEXTURES=1`, packed texels plus a
  copy), the mip chain is regenerated on the device, and `conv.project` /
  `field.tex_as_field` / texture effects sample it like the CPU does;
- `comp.blend` (a blend pass);
- WGSL shader nodes (§13): Field and Pixel shaders inside the fused kernels (also per texel,
  feeding a texture), Image shaders as render passes into their texture;
- CPU-only nodes (`gen.fire`) run in a CPU partition of the otherwise GPU instance; their
  output is uploaded in the same tick (no latency) and each such node is reported with a
  node-level `I01-GPU-FALLBACK` (info). A GPU-produced frame read by a CPU node arrives one
  frame late (`W0502`);
- `node_tap` previews (§10) read the tapped value back from the device (one frame of latency);
  opening a preview never moves an instance off the GPU, and the preview of a graph that no
  track plays runs on the GPU too.

What still falls back to the CPU per instance (uploaded as a frame, reported as a graph-level
`I01-GPU-FALLBACK`): a graph without an output node, an effect-input step outside an insert
chain, and an instance whose GPU build fails (the message carries the reason). A shader node
in such an instance is black and gets an error at the node (`E0707` for an Image output larger
than the adapter's `max_texture_dimension_2d`, else `E0701` "GPU pipeline rejected shader").

Insert effects are recorded by the GPU mixer at their position in the chain, followed by the
dry/wet blend. An insert whose graph cannot run on the GPU makes the whole show build for the
CPU (`W01-GPU-BUILD` names it). Meters are reduced on the GPU and downloaded with the frame.
`engine.status.backend` reports `cpu` or `gpu`, the adapter, and why the CPU is used. Live
output uses pipelined readback: the LED frame is one render tick behind the GPU submit, and
Render never waits on the GPU. Offline rendering uses a synchronous readback.

WGSL shader nodes are GPU-only: on the CPU backend (`--gpu off`, no adapter, or after a device
loss) they render black with `E0501` at the node, and the show adds `W0503` per instance (§13).

Device loss (01 §8.4, E9): Render holds the last good frame and Control recompiles the show for
the CPU (`engine.status.backend` says `cpu`, reason "… ; re-creating the GPU device"). A
background thread (`lux-gpu-recover`, never a real-time thread) then creates a new device after
1 s, 5 s and 30 s; the first one that initialises becomes the backend and the show is rebuilt
for it, so the engine returns to the GPU without a restart. Shaders running when the device was
lost stay out of that build (suspects, §13). If all three attempts fail, the engine stays on
the CPU and the reason says "GPU re-creation failed (…); retry with engine.gpu_retry". A device
lost again within 60 s of its re-creation counts as a flap; after two flaps in a row automatic
re-creation stops, so a bad driver cannot make the show flip between backends. In both cases
the operator retries with `lux-engine ctl engine.gpu_retry` (one immediate attempt in the
background; the result says whether it started). `lux-engine run` without `serve` behaves the
same way.

Software Vulkan for development and CI on Linux:

```sh
sudo apt-get install -y mesa-vulkan-drivers libvulkan1   # lavapipe
LUX_REQUIRE_GPU=1 cargo test -p lux-render --test gpu_alloc --test gpu_rt
LUX_REQUIRE_GPU=1 cargo test -p lux-engine --test gpu_e2e
```

GPU tests print a loud `GPU TEST SKIPPED` banner and pass when no adapter exists (macOS and
Windows CI); `LUX_REQUIRE_GPU=1` turns that into a failure.

The GPU backend agrees with the CPU within the WGSL accuracy table, not bit for bit (see
M1d-VERIFICATION §5, "Precision contract"). Chase edges (`lux.topo.chase_strand`, `gen.chase`
with softness 0) are anti-aliased over one pixel: a pulse whose edges fall on whole pixels is
as crisp as before, and otherwise the edge pixel is fractional. This keeps both backends
continuous at an edge.

`gpu_rt::edit_storm_never_misses_a_frame` prints one summary line: the adapter, the ticks and
skipped deadlines, the missed frames by cause (own / driver / late wake-up), and the worst tick
split into encoder/record/submit. `LUX_EDIT_STORM_SECS` shortens it. On lavapipe, driver stalls
are expected and only reported, because lavapipe runs the GPU work inside the submit.
`MESA_VK_ENABLE_SUBMIT_THREAD=1` gives it a hardware-like asynchronous queue.

**CI-only lavapipe crashes.** CI's Ubuntu runner can have a newer Vulkan loader and Mesa than
your machine. To reproduce a crash that only happens there:

```sh
CARGO_TARGET_DIR=… tools/gpu-repro-lavapipe.sh [-n RUNS] [-g] [-v] [-p PKG] TEST... [-- test args]
```

It builds the tests, then runs them in a loop in an `ubuntu:26.04` container with the same packages
as CI and `LUX_REQUIRE_GPU=1`. `-g` runs them under gdb with loader debug symbols and prints every
thread's backtrace at the first crash; `-v` adds the Vulkan validation layer.

The engine creates one `wgpu::Instance` per process (`GpuContext::new`). Recent Vulkan loaders unload
drivers with no device on a new instance's first enumeration, and that races with other threads
(see `device.rs`).

## 10. M1d over the API

Everything below goes through the same WebSocket session as §7 (and through `lux-engine ctl`).

| What           | How                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| -------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Meters         | `sub.add {"topic": "meters"}`: latest-wins `MetersMsg { epoch, strips: [{ path, levels: { mean, peak, color } }], master_pre, master_post }`, one strip per track and bus, named by document path (`/tracks/{t}`, `/buses/{b}`). `master.meters: false` in `mixer.json` turns them off                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| Clip slots     | `live.set {"path": "/tracks/{t}/session/slot", "value": n}` launches slot `n − 1` (`0` stops); every playable clip of every slot is its own graph instance. Slot grid edits: `cmd.apply` with the mixer commands `add_clip_slot`, `remove_clip_slot`, `set_slot_clip`                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| Inserts, scope | `live.set` on `…/inserts/{i}/bypass` and `…/mix`; `set_scope` (selection, feather) is a mixer command                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| Tempo          | `transport.set_bpm {"bpm": 128}` and `transport.tap_tempo {}` write `/project/settings/bpm` (undoable) and drive the transport                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| Backend        | `sys.status` → `backend: { kind, adapter, reason }`; after a device loss the engine re-creates the device on its own (§9); `engine.gpu_retry` → `{ started, detail }` starts one immediate attempt (operator retry)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| Node previews  | `stream.open {"kind": "node_tap", "rate_hz": 30, "params": {"graph", "node", "port", "preview": {"thumb": [w, h]}}}` (or `"preview": "scalar"`). The reply comes after Control has validated the target (`NotFound` for an unknown graph, node or port; `Busy` past 8 taps). Frames are LXB1 kind 3: a 6-byte image header (`lux_api::stream::image`) and an RGBA8 front-view thumbnail of that node's output (a scalar tap sends one `RgbaF32` texel). `stream.close` frees the slot. On the GPU backend the tapped value is read back from the device (one frame behind) and the instance stays on the GPU; a graph nothing plays previews through its own preview instance, on the GPU as well, so shader nodes preview lit |
| Live values    | `stream.open {"kind": "values", "params": {"slots": [s]}}` streams the current slot values (LXB1 kind 4; slots from `params.list`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| Diagnostics    | `graph.diagnostics {"graph": id}` checks a graph from the document (also graphs nothing plays, Library graphs included) and returns each diagnostic with quick-fixes as ready `cmd.apply` batches                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| Types          | `graph.types {"graph": id}` resolved port types of the played instance (Texture, Field, PixelSignal, …)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| Subgraphs      | `cmd.apply` graph ops `set_subgraph` (`{"Linked": {"library": id}}` or `{"Inline": graph}`), `expose_param`, `unexpose_param`, `group_into_subgraph`, `explode_subgraph`; `set_param` on a subgraph node sets an exposed param (structural: recompiles)                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| Presets        | `save_preset`, `delete_preset`, `recall_preset` (one undoable edit; live params take the value-only path), `apply_node_preset`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| Shader nodes   | A node of type `user.shader:<sha256 hex of its source>` with params `source` (WGSL with `//! lux.*` directives, §13) and optionally `file`. `add_shader_node` (`source` or project-relative `file`) inserts one and the engine computes the type; `set_shader_source` replaces the source (and type, params reconciled); an invalid source is rejected (`E0701`, with line/column) and the last good one keeps running. `shader.reflect {"source"}` checks a source without changing anything, `graph.node_types {"graph"}` returns the built-in descriptors plus the graph's shader descriptors (params from the directives), `shader.enable {"ty"}` re-enables a suspect shader                                              |

**Shader hot reload.** When a shader node names a `file` (relative paths resolve against the
project directory), the `lux-shader-watch` thread polls it every 250 ms. Each change becomes a
`set_shader_source` command from the system client: it is recorded in undo history and
recompiles only that node. A file is reported when its content changes (not on timestamp
alone, so a same-size save within one second is still seen). A file that does not validate is
rejected and the node keeps its last good source; `graph.diagnostics` then reports the
rejected edit's errors at the node (`E0701` with line/column, message prefixed "shader file
edit rejected, last good version running") until the file compiles again or is reverted.
Prepared shader types are cached; the engine keeps at most 64 beyond those the document uses
(an editor calling `shader.reflect` per keystroke does not grow memory without bound).

Node descriptors for the Studio are generated into `apps/studio/src/gen/nodes.ts` (see §1).

## 11. The M1d showcase: `examples/neon-garden`

A project that runs the M1d features together, on First Light's stage (the same props and
loopback controllers, so §2's notes on `127.0.0.2` and `lux-recv` apply unchanged). It renders at
40 Hz, 124 BPM.

| Part                     | What it is                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| ------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Track 1 `Plasma garden`  | `gen.plasma` whose hue an LFO swings (control output → `amount` param port) in OKLCH, with a **linked subgraph** `Rings` (a Library graph: `field.sphere` → `conv.gray` → `fx.colorize` → `comp.alpha`) composited over it with `comp.over`, folded per prop by `fx.mirror`. The subgraph's exposed `size` drives the sphere radius through `Linear(0.2, 1.6)`. Two graph presets: `Slow bloom` and `Hot`. **Insert** `Trails` (`fx.trails` → `fx.hue_shift`, 50 % wet) |
| Track 2 `Projector`      | **Clip slots**: slot 1 `Projector` (`field.radial` → `fx.gradient_map` → `conv.field_to_tex` 64×32 → `conv.project` with mip filtering → `fx.posterize`, screened with a hue-shifted copy of the texture wired straight into a pixel input, which inserts `field.tex_as_field`); slot 2 `Strobe bars` (`gen.bars` → `fx.strobe` at exactly 4 Hz, no limiter). Screen at 85 %, **scoped** to the `matrix` tag with a 0.25 m feather                                      |
| Track 3 `Fire`           | `gen.fire` (Fire2012 per strand, a CPU node), scoped to the roofline, Add; **post-fader send** (60 %) to the bus                                                                                                                                                                                                                                                                                                                                                        |
| Bus `Glow`               | **Insert** `Soft glow` (`fx.blur` → `fx.brightness`), Screen at 50 % into the master                                                                                                                                                                                                                                                                                                                                                                                    |
| Track 4 `Pulse shader`   | Graph `Shader sketch`: a WGSL Pixel shader node (`shaders/pulse.wgsl`, a pulse travelling along each strand) hot-reloaded from the file, Add at 60 %. It runs on the GPU; on the CPU backend it is black with `E0501` (and `W0503` for the show), see §13                                                                                                                                                                                                               |
| Track 5 `Kaleido shader` | Graph `Shader projector`: `field.radial` → `conv.gray` → `fx.gradient_map` → `conv.field_to_tex` 64×32 → a WGSL **Image** shader node (`shaders/kaleido.wgsl`: folds the texture into a turning kaleidoscope with `lux_sample`; `twist = 0` passes it through) → `conv.project` (mip, LOD 0.5). Add at 70 %, scoped to the `matrix` tag. GPU only, like track 4                                                                                                         |

```sh
target/release/lux-engine validate --project examples/neon-garden   # on the CPU: 2 × (E0501 + W0503), the two shader nodes
target/release/lux-engine render-frames --project examples/neon-garden --frames 80 --play \
    --out /tmp/neon-garden            # add --gpu require for the GPU backend
target/release/lux-engine run --project examples/neon-garden --port 7700 --arm --play
```

`validate` prints `I0802` for `shaders/`: the loader leaves files it does not own untouched.
On the GPU backend every instance runs on the GPU: the plasma and strobe clips, both inserts,
the projector (texel kernel, mip chain, sampling, blend pass), the fire graph (its `gen.fire`
node in the CPU partition, reported per node) and both shader tracks. On the CPU backend the
two shader tracks are black (Add blends: they add nothing).

Things to try against the running engine (ids are `01JNG000000000000000…`; `TR0002` is the
projector track, `GR0001` the plasma graph):

```sh
ID=01JNG000000000000000
lux-engine ctl live.set "{\"path\":\"/tracks/${ID}TR0002/session/slot\",\"value\":2}"   # strobe bars
lux-engine ctl cmd.apply "{\"seq\":1,\"commands\":[{\"kind\":\"graph\",\"args\":{\"op\":\"recall_preset\",\"graph\":\"${ID}GR0001\",\"preset\":\"${ID}PS0002\"}}]}"
lux-engine ctl cmd.apply "{\"seq\":2,\"commands\":[{\"kind\":\"graph\",\"args\":{\"op\":\"set_param\",\"graph\":\"${ID}GR0001\",\"node\":\"${ID}ND0104\",\"param\":\"size\",\"value\":1.0}}]}"
lux-engine ctl undo
# edit examples/neon-garden/shaders/pulse.wgsl or kaleido.wgsl: the node's source follows (doc.get)
lux-engine ctl cmd.apply "{\"seq\":3,\"commands\":[{\"kind\":\"graph\",\"args\":{\"op\":\"set_param\",\"graph\":\"${ID}GR0009\",\"node\":\"${ID}ND0905\",\"param\":\"segments\",\"value\":12}}]}"
```

`crates/lux-engine/tests/showcase.rs` drives this project over the WebSocket API on the CPU
and on the GPU backend: backend status, diagnostics of every graph (`E0501` for the shader
graphs on the CPU only), Texture types, meters of every strip and the bus (the shader strips
lit on the GPU, dark on the CPU), the pixels stream, `node_tap` thumbnails (of both shader
graphs too on the GPU), a clip-slot launch seen in the meters, insert bypass, the exposed param
in the compiled show, preset recall and undo in the live slot (`values` stream), and shader hot
reload. Offline it checks that both backends render the project without the shader tracks
identically with every instance on the GPU, that the shader tracks are black on the CPU, that
the pulse matches its Rust twin on the GPU, and that the kaleidoscope with `twist = 0` matches
the same texture chain without the Image node rendered on the CPU.

## 12. Stage edits, patching, identify and test patterns (M1e)

Stage edits go through `cmd.apply` like every other command (`{"kind":"stage","args":{"op":…}}`).
How each one reaches the running show:

| Edit          | Example ops                                                                               | What the engine does                                                                                                                                                                                                                                                                                                                     |
| ------------- | ----------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Geometry only | `nudge_transform`, `set_transform`, `align`, `mirror`, `set_pixel_positions` (same count) | **Geometry fast path**: the compiler rebuilds only the stage (positions, canvases, kNN) and ships a _geometry swap_ with the **same epoch**. Render replaces the show `Arc` and keeps every node state, live value and runtime. Output keeps its package (no output-plan rebuild). `stage.layout.geom_version` changes, `epoch` does not |
| Topology      | `set_hidden_nodes`, `reorder_emitters`, `add_prop`, `set_model` (count change)            | Incremental rebuild, new epoch. Per-pixel node state follows its pixels through `PixelRemap` (keyed by emitter and wire node)                                                                                                                                                                                                            |
| Patch         | `set_start_address`, `move_run`, `patch_run`, `set_ports`                                 | Output plan rebuilt for the affected controllers, new epoch. The new package is in place before the first frame of the epoch, so the wire moves in one step                                                                                                                                                                              |

Patch queries (R18, `09 C.3`) answer from the installed plan:

```sh
lux-engine ctl patch.lookup '{"pixel":0}'                  # pixel → controller, port, node, universe/channel parts, bytes
lux-engine ctl patch.find '{"universe":7,"channel":4}'     # address → pixel and colour component (R/G/B/W)
lux-engine ctl patch.find '{"controller":"<id>","byte":12}' # DDP / byte-addressed devices
lux-engine ctl patch.summary                               # per controller: universes, pixels, channels, per-port first/last
lux-engine ctl patch.guardrails                            # S0806–S0809 with their one-click fixes (as commands)
lux-engine ctl patch.fix '{"code":"S0806","target":"<diagnostic target>","fix":0,"seq":42}'
```

`patch.fix` applies a fix's commands as **one** undoable batch ("S0806: Set all to Auto").
It needs the `doc.edit` permission.

Pin a run's start address or move its channel:

```sh
lux-engine ctl cmd.apply '{"seq":1,"commands":[{"kind":"stage","args":{"op":"set_start_address",
  "run":{"controller":"<id>","port":0,"index":0},"start":{"kind":"pin","universe":9,"channel":4}}}]}'
```

Identify and test patterns (need `live.output`):

```sh
lux-engine ctl output.test_pattern '{"pattern":{"kind":"chase","speed_hz":2}}'           # every port
lux-engine ctl output.test_pattern '{"controller":"<id>","port":0,"pattern":{"kind":"solid_r"}}'
lux-engine ctl output.test_pattern '{"pattern":{"kind":"full_white"},"confirm":"yes"}'  # full white needs a confirm
lux-engine ctl output.test_pattern '{"on":false}'
lux-engine ctl output.identify '{"controller":"<id>","port":0}'   # Output-thread blink, works while Render is stalled
lux-engine ctl output.identify '{"target":{"prop":"<prop id>"}}'  # white on the prop's pixels (Render)
lux-engine ctl output.identify '{"on":false}'                     # every identify off
```

- Test patterns and prop identify are applied on Render after the mixer. Controller and
  port identify runs on Output.
- Identify switches itself off after `duration_s` (default 10 s).
- `panic` and `output.blackout` clear every overlay and identify. They do not come back when
  the blackout is released.
- Active overlays are listed in `engine.status.overlays`.
- The overlay `level` is a plain user multiplier (default 1). No limiter is applied.

Live colour profile:

- An inline controller colour profile with Greedy W extraction exposes
  `/outputs/<controller>/white_amount` as a live value (`live.set`, 0..1). It is applied in
  the colour pass without a recompile.
- The FrameLocked send offset adapts on Output: `p99(render) + 1 ms`, slewed and clamped.

E2E coverage:

- `crates/lux-engine/tests/m1e_api.rs` drives all of the above over the real WebSocket API,
  with loopback sACN, Art-Net and DDP receivers.
- `crates/lux-engine/tests/zero_alloc.rs::serving_engine_stage_edit_storm_is_allocation_free`
  checks that Render and Output stay allocation-free under a stage edit storm.

## 13. Writing a WGSL shader node (M1c-B1)

A shader node is a WGSL file whose `//! lux.*` directives declare its params and inputs (02
§10.3). Shader nodes run **on the GPU only**: on the CPU backend the node is black with `E0501`
and the show reports `W0503` per instance.

```wgsl
//! lux.node name="Chase" loop_limit=4096 loop_budget=1048576
//! lux.param span : f32 = 0.1 range(0, 1) label("Width")
//! lux.param mode : enum(forward, backward) = forward
//! lux.param tint : color = #ff8000
//! Free text after `//!` is documentation.
struct Params { span: f32, mode: u32, tint: vec4<f32> }
@group(0) @binding(0) var<uniform> params: Params;
fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> {
    let head = fract(ctx.time * 0.25);
    let d = abs(ctx.strand_u - head);
    return params.tint * select(0.0, 1.0 - d / params.span, d < params.span);
}
```

- **Flavours** (by entry point): `fn field(ctx: LuxCtx) -> vec4<f32>` (or `-> f32`) — a field
  evaluated per pixel, fused into the surrounding kernels; `fn pixel(ctx: LuxCtx, i: u32) ->
vec4<f32>` — like a field plus `lux_load(INPUT, j)` reads of `//! lux.input NAME : frame`
  inputs (reading only `lux_load(INPUT, i)` keeps the node fusible; any other index makes it
  opaque: the input is materialized and out-of-range reads return 0); `fn image(uv: vec2<f32>,
px: vec2<f32>) -> vec4<f32>` with `//! lux.output out : texture size(w, h)` — a texture pass
  (premultiplied RGBA; `width` / `height` params). `@compute` entry points are `E0706`.
- **Outputs** are RGBW (`vec4`: r, g, b, w; α is 1); a `f32` field is `[v, 0, 0, 0]`.
- **`LuxCtx`**: `pos`, `pos_norm`, `normal` (zero in M1, `I0705`), `uv`, `strand_u`,
  `strand_index`, `strand_len`, `grid`, `grid_size`, `prop_index`, `prop_rand`, `pixel_rand`,
  `time` (s, wraps at 3600), `beat` (wraps at 1024), `dt`. Only the fields a shader reads are
  computed.
- **Texture inputs**: `//! lux.input NAME : texture` with a matching
  `var NAME: texture_2d<f32>;` global (any `@group`/`@binding`: the engine rebinds) takes a texture edge
  (`conv.field_to_tex`, another Image shader). Field, Pixel and Image shaders can all read
  texture inputs; mip levels are regenerated on the GPU after every write.
- **Prelude helpers**: hashing `lux_hash_u32`, `lux_hash11/21/31/33` (integer in),
  `lux_hashf11/21/31/33` (float in); `lux_noise3`, `lux_fbm3(p, octaves, lacunarity, gain)`,
  `lux_worley3`; colour `lux_hsv2rgb`, `lux_rgb2hsv`, `lux_lin_to_oklab`, `lux_oklab_to_lin`,
  `lux_palette`, `lux_palette_cos(t, a, b, c, d)`; `lux_rotate2`; textures `lux_sample(t, uv)`
  and `lux_sample_level(t, uv, lod)` — bilinear, UV (0, 0) top-left, clamp to edge, the same
  arithmetic as the CPU texture sampler (`textureSampleLevel` with your own sampler also works,
  but follows the hardware's filtering precision); `lux_audio_band(i)` (0 in M1). Frame values
  for helpers and Image shaders: `lux_frame.time`, `.beat`, `.dt`, `.size` (Image output
  size in texels).
- **Param types**: `f32` (unbounded unless `range`), `i32`, `u32`, `bool`, `enum(a, b, …)`,
  `color` (`#rrggbb` sRGB or a linear tuple), `vec2`..`vec4`; attributes `range(a, b)`,
  `curve(linear|log|exp)`, `label("…")`, `unit(m|s|deg|hz|beats|"%")`, `doc("…")`. Every
  directive needs a matching member of the params struct and vice versa.
- **Errors** carry a line and UTF-16 column (`shader.reflect`, `graph.diagnostics`). The old
  `//! @param` / `@kind` grammar is rejected with `E0701` and a migration hint.
- **Loops** are guarded in the compiled IR (hang protection, not a content limit): each loop
  breaks after `loop_limit` passes (default 4096, up to 65536) and all loops of one invocation
  share `loop_budget` passes (default 2^20, up to 2^24). The shader continues with what it
  computed.

Adding one: `cmd.apply` with `{"kind":"graph","args":{"op":"add_shader_node","graph":G,
"file":"shaders/chase.wgsl","pos":[0,0]}}` (or `"source": "…"`); the engine reads the file
(project-relative only) and computes the type `user.shader:<sha256>`. `shader.reflect
{"source": …}` checks a source without changing anything; `graph.node_types {"graph": G}`
returns the descriptors including the graph's shaders.

**Hot reload**: edit the file while the engine runs; the node's source follows within ~250 ms
(an undoable `set_shader_source`). Params are reconciled: same-named params keep valid values,
removed ones are pruned, new ones read their defaults. An edit that does not compile is
rejected with its diagnostics (also listed by `graph.diagnostics` for that graph while the
bad file stays on disk) and the last good source keeps rendering. Changing only `//!`
lines (labels, ranges, defaults) reuses the compiled GPU pipeline.

**On the GPU** (02 §10.4, "the previous pipeline stays live until the new one validates"): a
source can pass naga and still be rejected when the GPU pipeline is built, for example an Image
output larger than the adapter's `max_texture_dimension_2d` (`E0707`; other rejections are
`E0701`). The engine then keeps running the node's last good version in that instance and
reports the rejection at the node ("GPU pipeline rejected shader: …; the last good version
keeps running until the new one builds", also in `graph.diagnostics`). The document holds the
new source: undo returns to the running version (the error clears), redo rejects again, and
the next edit that builds replaces the program. The same applies to a param edit that changes
the build (an Image `width` / `height` too large). The last good version lives in memory per
engine process and is recorded only for versions that built on the GPU. When a project is
opened with a source the GPU rejects (or after a restart), there is no last good version: the
node is black with the error at the node ("… the node renders black until the source is
fixed") and the rest of its graph falls back to the CPU. `node_tap` previews of shader nodes
work on the GPU (one frame behind), also in graphs no track plays.

**Suspect shaders**: if the GPU device is lost while a newly introduced shader is running (or
the engine dies with it), the shader is marked suspect in `<data_dir>/state/shader_guard.json`
and later builds leave it out (black, `W0704`), including the build for the device re-created
after the loss (§9). After fixing it, re-enable it with
`lux-engine ctl shader.enable '{"ty":"user.shader:<sha256>"}'`. A shader is "newly introduced"
until it has run 2 s on a live GPU epoch; the first epoch after a device re-creation arms the
shaders that were not yet proven (the boot epoch itself is not armed), so a second loss within
2 s of a re-creation makes them suspect.

## 14. The editors in the Studio (M1c part A)

`pnpm app` (or `lux-engine studio`) serves the Studio with the M1c editors. The mode tabs are
Stage (Ctrl+1), Content, Perform (Ctrl+3), Arrange, Output (Ctrl+5) and Show (Ctrl+6); the Graph
editor arrives with M1c part B. Everything below runs against the real engine and its project:
the edits are ordinary undoable commands, Ctrl+S saves them to the project files.

**Stage** (07 §10, 03): the props tree, the 3D viewport and the inspectors.

- The viewport draws the engine's pixel geometry (`stage.pixel_geometry`, LXPG) with the live,
  decimated `pixels` stream (WebGL2 in a worker; WebGPU where available). The chips show the
  backend, the stream rate and decimation, `Live`, the pixel count and the frame rate.
- Transform edits (gizmo, inspector fields, nudges) take the engine's geometry fast path: the
  geometry version moves, the topology version and pixel count do not, the stream keeps going.
  Node-count, model, add and delete edits change the topology: the engine recompiles and the
  preview remaps to the new pixel count. A gizmo drag is one undo entry.
- Click a lit LED: its prop is selected and the bottom-left readout shows where that pixel goes
  on the wire (`patch.lookup`: controller, port, universe and channels, wire order).
- **Select by query…** checks the query on the engine (`stage.selection.resolve`), shows parse
  errors with their column, and can save the result as a selection or a group.
- **Canvases → Add** creates a canvas; the engine compiles it (`stage.canvases`), and a double
  click opens its 2D view (`Back to 3D` returns).
- Place (A), polyline (D) and matrix (M) tools add props; Delete removes the selection.
- New entities get ULIDs from the Studio (the engine refuses any other id form).

**Output** (09 patching UI): the controllers table, port strips (drag strings to patch, Alt+arrows
to move runs), the universe map (click a span to read it), **Find address** (Ctrl+F,
`patch.find`), walk pixels (`TestPattern::SingleNode`, one node at full level), the colour-order
wizard (`output.wire_byte`, then `output.color_order.apply` as one undo entry), test patterns at
100 % by default, the active-tests chip (Esc stops every test), the Output blackout with the
engine's confirmation, guardrails S0806–S0809 with their one-click fixes (`patch.fix`), and the
installer sheet (CSV and print).

**Perform** (07 §11): one strip per track with intensity, opacity (0–100 %, no cap), mute, solo,
blend mode, inserts and sends, the master strip and the clip grid. A fader drag sends `live.set`
while it moves and commits one document edit on release. The engine advertises `meters.v1` and
`clips.v1`: strip meters show the engine's levels, a clip press sends `clip.launch` (Stop sends
`clip.stop`), and each tile of a playing clip shows its track's live output through a track tap
(`stream.open {"kind": "pixels", "params": {"tap": "track", "track_id"}}`, at most 8 at once). Track
taps work on both render backends; on the GPU backend tapped tracks share readback lanes and take
turns when there are more tapped tracks than lanes. Against an engine without these features the
header says `Meters: not served` and `Clips: read-only`.

**Show** (07 §14): big track cards, the master fader, Blackout and hold-for-Panic. Entering Show
stops every test pattern (07 §19.6). An admin can lock the show (`sys.config.set
{show_lock:true}`); while it is locked the engine refuses document edits from sessions without
the `show_lock` permission (paired editors and operators), and every Show view shows who locked
it. A paired device gets its role from the pairing code:

```sh
lux-engine ctl auth.pairing.start '{"role":"editor","name":"FOH laptop"}'   # then open http://<host>:7700/#pair=<code>
```

E2E coverage (real engine, `pnpm e2e:real`):

| Spec                          | Flows                                                                                                                                                                                                                                              |
| ----------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `tests/real/stage.spec.ts`    | geometry fast path, topology remap, undo/redo, save and reopen; live preview pixels; click-to-address, engine-resolved selections and groups, canvases and the 2D view, place and delete                                                           |
| `tests/real/patching.spec.ts` | test pattern, tests chip and Esc, Output blackout, find (with `lux-recv` on the wire); walk pixels; port settings, the colour-order wizard and the universe map; guardrails S0807 and S0806 raised and cleared, with the engine's 1-based messages; controller add by address and adopt ("Add like this…") |
| `tests/real/perform.spec.ts`  | opacity drag (live while moving, one undo entry), blend, mute on the wire, meters and clips served; Show stops tests, the show lock across an admin and a paired editor, Show blackout on the wire                                                 |
| `tests/real/a2.spec.ts`       | 07 §27.6 exit 1 (mirror deep-equals `doc.snapshot`), 3 (Show overrides make no undo entry), 4 (socket drop mid-gesture), 5 (resume, resync after the keep window, idempotent `seq`), 6 (preemption names the holder), W7 real meters               |
| `tests/real/clips.spec.ts`    | on `neon-garden`, CPU and GPU backends: clip launch from a press and the keyboard, the playing tile draws the track's pixels, meters move, Stop stops                                                                                              |
| `tests/real/output.spec.ts`   | arming, controller health, master fader and blackout on sACN, Art-Net and DDP                                                                                                                                                                      |
| `tests/real/c1-graph.spec.ts` | M1c-C1: add and wire a node inside an inline subgraph (live thumbnail, undo/redo); Materialize keeps the hidden converter's id (no dropped frame, one undo entry); a node preset saved to the project, seen by a second Studio, reopened and recalled; the perf overlay (`P`) on the CPU and GPU backends; two Studios' thumbnails; a removed track's tap ends with `stream.closed`; equal fader heights |

The mock-engine suites (`pnpm e2e`, `pnpm e2e:docker`) add the §23.2 Stage scenarios, the 1 M-pixel
preview perf harness (`/__perf/stage`, `tests/e2e/perf.spec.ts`), the 07 §27.6 exit tests and the
visual goldens.

## Per-node timing (`telemetry_frames`, M1c-C1 X5)

The graph editor's perf overlay (`P`, or the "Perf" chip) opens a `telemetry_frames` stream
(LXB1 kind 7) while it is visible. Without a subscriber Render times only its phases.

- **CPU:** the graph runtime times each step (node or fused kernel) with `Instant` at step
  boundaries, allocation-free; fused kernels report `KERNEL_BIT | kernel` entries that
  `telemetry.layout` maps to their nodes (`kernels[].nodes`).
- **GPU:** when the adapter has `TIMESTAMP_QUERY`, every compute pass of the show is bracketed by
  timestamp writes, resolved and read back through a non-blocking ring (a few frames late).
  `gpu_timing` in each message says how to read GPU values: `0` CPU backend, `1` measured,
  `2` unsupported by the adapter (the overlay shows `GPU —` with the reason), `3` disabled.
- **Disable GPU timestamps:** `LUX_GPU_TIMESTAMPS=0` (also `off`, `false`, `no`) in the engine's
  environment; the stream then reports `3` (disabled).
- Check it from a script: `lux-engine ctl telemetry.layout` lists the instances, their node ids
  and the fused kernels' members.
