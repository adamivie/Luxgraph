# Running LuxGraph (M0 + M1)

This page covers how to run the app (engine + Studio in the browser), build the workspace, run
the `examples/first-light` demo, watch it with the `lux-recv` virtual receiver, and what every
`lux-engine` flag does. For the crate map and
cross-crate contracts, see [`M0-interfaces.md`](M0-interfaces.md).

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

* Without `--project`, the default project `<data_dir>/projects/first-light` is used. The first
  launch creates it from the First Light example compiled into the binary; later launches
  reopen it with your saved edits. `<data_dir>` is `$LUXGRAPH_DATA_DIR`, else
  `$XDG_DATA_HOME/luxgraph` (`~/.local/share/luxgraph`) on Linux,
  `~/Library/Application Support/LuxGraph` on macOS, `%APPDATA%\LuxGraph` on Windows.
* `--project DIR` opens `DIR`, or creates a new empty project there if it does not exist.
* Output stays disarmed until you arm it in the Studio (or pass `--arm`).
* For a single self-contained binary, build with the Studio embedded:
  `pnpm -C apps/studio build && cargo build --release -p lux-engine --features embed-studio`
  (the build fails with a clear message if `apps/studio/dist` has not been built;
  `LUX_STUDIO_DIST=DIR` embeds another build).

| `studio` flag | Meaning |
|---|---|
| `--project DIR` | Project to open or create (default: the default project above) |
| `--port N` | Loopback port (default 7700; `0` picks a free one) |
| `--bind ADDR:PORT` | Serve on another address instead, e.g. `0.0.0.0:7700` for tablets on the LAN (they pair with a code, §8) |
| `--open` | Open the URL in the default browser |
| `--studio-dir DIR` | Serve this Studio build instead of the discovered one |
| `--allow-host HOST`, `--allow-origin ORIGIN`, `--no-local-pairing` | Network access, see §8 |
| `--arm`, `--play`, `--hz`, `--bpm`, `--safe-mode`, `--force-unlock`, `--threads` | As for `run` |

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
the wire, and Perform/Show. They run one at a time (fixed UDP ports). `LUX_ENGINE_BIN` /
`LUX_RECV_BIN` select other binaries (default `target/debug/`). CI runs it in the `studio-real`
job.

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
| | `--gpu off\|auto\|require` | Render backend (M1d, see §9). Default `auto` for `run` and `studio`, `off` for `render-frames` |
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
| `studio` | see §0 | Engine + Studio web app on one port |
| `run`, `studio` | `--allow-host HOST` | Also accept this `Host` name (repeatable, §8) |
| | `--allow-origin ORIGIN` | Also accept browser pages from this origin (repeatable, §8) |
| | `--studio-dir DIR` | Serve the Studio build in DIR at `/` |
| | `--no-local-pairing` | Never grant local browser sessions; browsers pair with a code |
| `run` | `--web-ui` | Serve the discovered Studio build at `/` (§0) |
| `pair` | `--role R`, `--name N`, `--ttl S` | Print a single-use pairing code for a new device (§8); `--port`, `--url`, `--token` select the engine as for `ctl` |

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
* `LUX_GPU=0`: never open a GPU adapter (same as `--gpu off`).
* `LUX_GPU_BACKENDS`: restrict wgpu backends, e.g. `vulkan`, `metal`, `dx12`, `gl`.
* `LUX_REQUIRE_GPU=1` (tests only): a GPU test without an adapter fails instead of skipping.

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

## 7. Serving the API (M1a)

`run` with any of `--serve ADDR:PORT`, `--port N`, `--sidecar` or `--print-token` starts the
**serving engine** (`lux_engine::backend`). On top of the M0 threads it runs:

| Thread | Class | Role |
|---|---|---|
| main (Control) | normal | Owns the document, the undo log and command application (`ControlService`); answers API requests (C5); schedules compiles; installs epochs; republishes the readback at ≤ 30 Hz; batches journal lines |
| `lux-compiler` | low | Incremental show compiles (latest-wins, 33 ms gesture debounce). Value-only edits skip it (`SetDocValue` slot writes) |
| `lux-graveyard` | low | Drops retired epochs, output packages and released shows, never on Render / Output |
| `lux-preview` | normal | Encodes `pixels` streams from the preview bus (LXB1 frames) |
| `lux-persist` | normal | Project lock and heartbeat, saves, autosave snapshots and the journal |
| tokio runtime (`lux-api`) | normal | WebSocket / REST server, sessions, auth, `values` / `live.state` streams |

Ports and discovery:

* `--port 7700` serves on `127.0.0.1:7700` (the default port when only `--sidecar` or
  `--print-token` is given). `--port 0` picks a free port. `--serve 0.0.0.0:7700` serves on
  every interface (use tokens).
* WebSocket endpoint `ws://HOST:PORT/ws`, subprotocol `luxgraph.v1`. The first message must
  be `session.hello`.
* On bind the engine writes `<runtime_dir>/luxgraph/engine-<port>.json` (mode `0600`). It
  holds the port, the pid, the project and the **local owner token** (role `admin`). The
  runtime dir is `$XDG_RUNTIME_DIR` on Linux, `~/Library/Application Support/LuxGraph/run`
  on macOS and `%LOCALAPPDATA%\LuxGraph\run` on Windows. The file is removed on clean
  shutdown.
* `--sidecar` prints one JSON line on stdout once listening:
  `{"event":"listening","pid":…,"port":…,"url":"ws://127.0.0.1:…/ws","runtime_file":"…"}`.
  The token is never printed (read it from the runtime file). `--print-token` prints it.
* More tokens (other roles, remote devices) live in `<config_dir>/tokens.json`. Manage them
  with `lux-engine token create NAME --role operator`, `token list` and `token revoke NAME`.

Project service (serving engine only):

* The project lock is taken when the project opens. A second engine on the same project
  exits with code 4 unless `--force-unlock`.
* Every applied batch is appended to the autosave journal (`<project>/.autosave/`, flushed to
  the OS per batch, fsynced every second). A snapshot is written at open and every 60 s while
  the document changes.
* A clean shutdown (SIGINT / SIGTERM / `sys.shutdown`) writes the clean marker. After a crash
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

* Correct `Content-Type` per extension; unknown extensions are `application/octet-stream`
  with `X-Content-Type-Options: nosniff`.
* `index.html` (and the SPA fallback) is `Cache-Control: no-cache` with an `ETag`
  (conditional requests get `304`). Files under `assets/` (Vite's content-hashed output) are
  `public, max-age=31536000, immutable`. Other files are `no-cache`.
* Client routes (`/graph/…`, any path whose last segment has no `.`) get `index.html`; a
  missing file (`/x.png`) is `404`, and unknown `/api/…` paths never fall back.
* Every response carries the headers of `vite.config.ts`: `Cross-Origin-Opener-Policy:
  same-origin` and `Cross-Origin-Embedder-Policy: require-corp` (cross-origin isolation for
  `SharedArrayBuffer`), plus `Cross-Origin-Resource-Policy: same-origin`,
  `Referrer-Policy: no-referrer`, and on HTML a `Content-Security-Policy` and
  `X-Frame-Options: DENY`.
* Only `GET` and `HEAD` (`405` otherwise). Paths are percent-decoded once, strictly; `..`,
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

1. *Local session.* The page the engine served calls `POST /api/v1/pair/local
   {"device_name": "…"}`. The engine grants an `admin` session token (valid until the engine
   stops, never written to disk) only if all of these hold: the TCP peer is loopback, `Host`
   names loopback, `Origin` is exactly `http://<Host>`, `Sec-Fetch-Site` (when sent) is
   `same-origin`, and the connecting socket belongs to the same OS user as the engine (Linux:
   the socket's owner in `/proc/net/tcp{,6}`). Anything else gets `403` and pairs with a code.
   On platforms where the user check is not available yet (macOS, Windows), `studio` instead
   prints a launch link carrying a single-use code in the URL **fragment**
   (`http://127.0.0.1:7700/#pair=123456`, valid 10 minutes); fragments are never sent to a
   server. `--no-local-pairing` turns local sessions off everywhere.
2. *Pairing code.* `lux-engine pair [--role operator] [--name "FOH iPad"] [--ttl 120]` asks the
   running engine (`auth.pairing.start`, admin only) for a 6-digit, single-use code and prints
   it with the address to open. The device sends `POST /api/v1/pair {"code", "device_name"}`
   and receives a stored device token (in `<config_dir>/tokens.json`, revocable with
   `lux-engine token revoke NAME`). At most 16 codes are outstanding; a code is void after
   5 wrong guesses in total, and 10 failures from one address lock it out for 10 minutes
   (`429`). The lockout refuses codes and unknown tokens from that address; a valid token
   still connects, so another local process cannot lock the Studio out of its engine. A code can also authenticate one WebSocket session directly:
   `session.hello` with `"auth": {"pairing_code": "123456"}`.
3. *Owner token.* Scripts and `ctl` keep using the owner token from the runtime file.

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

On the GPU backend each clip instance is compiled to WGSL kernels; the control part of a graph
(LFOs, envelopes, parameter math) still runs on the CPU every tick and is uploaded with the
frame. Instances the GPU path cannot run (texture nodes, unsupported steps) fall back to the CPU
per instance and are uploaded as frames (`W01-GPU-BUILD` info diagnostic). Mixer inserts force
the whole show onto the CPU in M1d. Live output uses pipelined readback: the LED frame is one
render tick behind the GPU submit, and Render never waits on the GPU. Offline rendering uses a
synchronous readback.

Device loss is one-way: Render holds the last good frame, Control recompiles the show for the
CPU and the engine stays on the CPU until restart.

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

## 10. Stage edits, patching, identify and test patterns (M1e)

Stage edits go through `cmd.apply` like every other command (`{"kind":"stage","args":{"op":…}}`).
How each one reaches the running show:

| Edit | Example ops | What the engine does |
|---|---|---|
| Geometry only | `nudge_transform`, `set_transform`, `align`, `mirror`, `set_pixel_positions` (same count) | **Geometry fast path**: the compiler rebuilds only the stage (positions, canvases, kNN) and ships a *geometry swap* with the **same epoch**. Render replaces the show `Arc` and keeps every node state, live value and runtime. Output keeps its package (no output-plan rebuild). `stage.layout.geom_version` changes, `epoch` does not |
| Topology | `set_hidden_nodes`, `reorder_emitters`, `add_prop`, `set_model` (count change) | Incremental rebuild, new epoch. Per-pixel node state follows its pixels through `PixelRemap` (keyed by emitter and wire node) |
| Patch | `set_start_address`, `move_run`, `patch_run`, `set_ports` | Output plan rebuilt for the affected controllers, new epoch. The new package is in place before the first frame of the epoch, so the wire moves in one step |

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

* Test patterns and prop identify are applied on Render after the mixer. Controller and
  port identify runs on Output.
* Identify switches itself off after `duration_s` (default 10 s).
* `panic` and `output.blackout` clear every overlay and identify. They do not come back when
  the blackout is released.
* Active overlays are listed in `engine.status.overlays`.
* The overlay `level` is a plain user multiplier (default 1). No limiter is applied.

Live colour profile:

* An inline controller colour profile with Greedy W extraction exposes
  `/outputs/<controller>/white_amount` as a live value (`live.set`, 0..1). It is applied in
  the colour pass without a recompile.
* The FrameLocked send offset adapts on Output: `p99(render) + 1 ms`, slewed and clamped.

E2E coverage:

* `crates/lux-engine/tests/m1e_api.rs` drives all of the above over the real WebSocket API,
  with loopback sACN, Art-Net and DDP receivers.
* `crates/lux-engine/tests/zero_alloc.rs::serving_engine_stage_edit_storm_is_allocation_free`
  checks that Render and Output stay allocation-free under a stage edit storm.

## 11. The editors in the Studio (M1c part A)

`pnpm app` (or `lux-engine studio`) serves the Studio with the M1c editors. The mode tabs are
Stage (Ctrl+1), Content, Perform (Ctrl+3), Arrange, Output (Ctrl+5) and Show (Ctrl+6); the Graph
editor arrives with M1c part B. Everything below runs against the real engine and its project:
the edits are ordinary undoable commands, Ctrl+S saves them to the project files.

**Stage** (07 §10, 03): the props tree, the 3D viewport and the inspectors.

* The viewport draws the engine's pixel geometry (`stage.pixel_geometry`, LXPG) with the live,
  decimated `pixels` stream (WebGL2 in a worker; WebGPU where available). The chips show the
  backend, the stream rate and decimation, `Live`, the pixel count and the frame rate.
* Transform edits (gizmo, inspector fields, nudges) take the engine's geometry fast path: the
  geometry version moves, the topology version and pixel count do not, the stream keeps going.
  Node-count, model, add and delete edits change the topology: the engine recompiles and the
  preview remaps to the new pixel count. A gizmo drag is one undo entry.
* Click a lit LED: its prop is selected and the bottom-left readout shows where that pixel goes
  on the wire (`patch.lookup`: controller, port, universe and channels, wire order).
* **Select by query…** checks the query on the engine (`stage.selection.resolve`), shows parse
  errors with their column, and can save the result as a selection or a group.
* **Canvases → Add** creates a canvas; the engine compiles it (`stage.canvases`), and a double
  click opens its 2D view (`Back to 3D` returns).
* Place (A), polyline (D) and matrix (M) tools add props; Delete removes the selection.
* New entities get ULIDs from the Studio (the engine refuses any other id form).

**Output** (09 patching UI): the controllers table, port strips (drag strings to patch, Alt+arrows
to move runs), the universe map (click a span to read it), **Find address** (Ctrl+F,
`patch.find`), walk pixels (`TestPattern::SingleNode`, one node at full level), the colour-order
wizard (`output.wire_byte`, then `output.color_order.apply` as one undo entry), test patterns at
100 % by default, the active-tests chip (Esc stops every test), the Output blackout with the
engine's confirmation, guardrails S0806–S0809 with their one-click fixes (`patch.fix`), and the
installer sheet (CSV and print).

**Perform** (07 §11): one strip per track with intensity, opacity (0–100 %, no cap), mute, solo,
blend mode, inserts and sends, the master strip and the clip grid. A fader drag sends `live.set`
while it moves and commits one document edit on release. Meters and clip launch need the engine's
`meters.v1` / `clips.v1` features (M1d); until the engine advertises them the header shows
`Meters: not served` and `Clips: read-only`.

**Show** (07 §14): big track cards, the master fader, Blackout and hold-for-Panic. Entering Show
stops every test pattern (07 §19.6). An admin can lock the show (`sys.config.set
{show_lock:true}`); while it is locked the engine refuses document edits from sessions without
the `show_lock` permission (paired editors and operators), and every Show view shows who locked
it. A paired device gets its role from the pairing code:

```sh
lux-engine ctl auth.pairing.start '{"role":"editor","name":"FOH laptop"}'   # then open http://<host>:7700/#pair=<code>
```

E2E coverage (real engine, `pnpm e2e:real`):

| Spec | Flows |
|---|---|
| `tests/real/stage.spec.ts` | geometry fast path, topology remap, undo/redo, save and reopen; live preview pixels; click-to-address, engine-resolved selections and groups, canvases and the 2D view, place and delete |
| `tests/real/patching.spec.ts` | test pattern, tests chip and Esc, Output blackout, find (with `lux-recv` on the wire); walk pixels; port settings, the colour-order wizard and the universe map; a guardrail raised and cleared |
| `tests/real/perform.spec.ts` | opacity drag (live while moving, one undo entry), blend, mute on the wire, meters/clips feature states; Show stops tests, the show lock across an admin and a paired editor, Show blackout on the wire |
| `tests/real/output.spec.ts` | arming, controller health, master fader and blackout on sACN, Art-Net and DDP |

The mock-engine suites (`pnpm e2e`, `pnpm e2e:docker`) add the §23.2 Stage scenarios, the 1 M-pixel
preview perf harness (`/__perf/stage`, `tests/e2e/perf.spec.ts`), the 07 §27.6 exit tests and the
visual goldens.
