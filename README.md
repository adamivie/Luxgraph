# LuxGraph (codename)

A real-time LED, pixel-mapping and lighting workstation. It combines node-graph content (ComfyUI/TouchDesigner style), an Ableton-style Session/Arrangement mixer, Resolume-style live mixing, Jinx-style DJ decks, xLights-grade props, and every major lighting protocol.

Start with the spec: [`docs/spec/00-architecture.md`](docs/spec/00-architecture.md).

## Quick start (M0)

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

See [`docs/dev/RUNNING.md`](docs/dev/RUNNING.md) for every flag, the demo's contents, signals
and telemetry, and [`docs/dev/M0-interfaces.md`](docs/dev/M0-interfaces.md) for the code layout.
