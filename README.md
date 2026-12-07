# LuxGraph (codename)

A real-time LED, pixel-mapping and lighting workstation. It combines node-graph content (ComfyUI/TouchDesigner style), an Ableton-style Session/Arrangement mixer, Resolume-style live mixing, Jinx-style DJ decks, xLights-grade props, and every major lighting protocol.

Start with the spec: [`docs/spec/00-architecture.md`](docs/spec/00-architecture.md).

## Run the app

```sh
pnpm install   # once
pnpm app       # = pnpm -C apps/studio build && cargo run --release -p lux-engine -- studio --open
```

`lux-engine studio` serves the Studio and the engine API on one port
(`http://127.0.0.1:7700/`), opens the browser, and connects it without any token copying.
The first launch creates the default project from the First Light example; later launches
reopen it with your edits. `--project DIR` opens (or creates) another project. To pair a
tablet or a second computer, run `lux-engine pair` and type the code it prints. A single
binary with the Studio built in: `cargo build --release -p lux-engine --features embed-studio`.
Developing the Studio with hot reload against a running engine, and the real-engine
end-to-end suite (`pnpm e2e:real`): [`docs/dev/RUNNING.md`](docs/dev/RUNNING.md) §0.

## Quick start (engine only)

```sh
cargo build --release -p lux-engine -p lux-recv

# Check the demo show and export its receiver layout
target/release/lux-engine validate --project examples/first-light \
    --export-layout /tmp/first-light-layout.json

# Terminal 1: the virtual receiver (Art-Net, sACN, DDP) drawing to the terminal
target/release/lux-recv --layout /tmp/first-light-layout.json --term

# Terminal 2: run the show, armed and playing (Ctrl-C stops gracefully)
target/release/lux-engine run --project examples/first-light --arm --play

# Or render offline to PNG and raw wire bytes, without a network
target/release/lux-engine render-frames --project examples/first-light \
    --frames 100 --play --out /tmp/first-light-frames
```

Serve the API (M1a): edit the show live from any WebSocket client or `ctl`.

```sh
# Serve on loopback; the owner token is in $XDG_RUNTIME_DIR/luxgraph/engine-7700.json
target/release/lux-engine run --project examples/first-light --port 7700 --arm --play

# In another terminal (ctl finds the engine and its token through the runtime file)
target/release/lux-engine ctl sys.status
target/release/lux-engine ctl live.set '{"path":"/master/intensity","value":0.5}'
target/release/lux-engine ctl project.save
```

Edits are journaled; after a crash the next `run` recovers them.

See [`docs/dev/RUNNING.md`](docs/dev/RUNNING.md) for every flag, the demo's contents, signals
and telemetry, and [`docs/dev/M0-interfaces.md`](docs/dev/M0-interfaces.md) for the code layout.
