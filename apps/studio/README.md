# LuxGraph Studio (`apps/studio`)

The operator UI for LuxGraph (spec: [`docs/spec/07-studio-ux.md`](../../docs/spec/07-studio-ux.md)).
This package is the web build: Vite + React 19 + TypeScript (strict), styled with vanilla-extract
from design tokens, state in Zustand. The Tauri desktop shell (07 §2, `src-tauri/`) wraps the same bundle.

Visual reference: the approved prototypes in [`docs/design/prototype/`](../../docs/design/prototype/).
The design system (07 §7) is a hard requirement: all colours, shadows and filters come from
`src/design/tokens.ts`, and lint fails on anything else.

## Commands

Run from the repo root with `pnpm -C apps/studio <script>`, or from this folder with `pnpm <script>`.
Install once at the repo root: `pnpm install` (one lockfile, `pnpm-lock.yaml`).

| Script               | What it does                                                                                                                                      |
| -------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| `dev`                | Vite dev server on http://localhost:5173 (cross-origin isolated)                                                                                  |
| `build`              | Production build into `dist/`                                                                                                                     |
| `preview`            | Serve `dist/` on http://localhost:4173                                                                                                            |
| `lint`               | ESLint (type-aware, design-token rules, module boundaries) + `prettier --check`                                                                   |
| `lint:fix`           | ESLint `--fix` + `prettier --write`                                                                                                               |
| `format`             | `prettier --write .`                                                                                                                              |
| `typecheck`          | `tsc -b` over app, tooling and e2e projects                                                                                                       |
| `test`               | vitest: `unit` project (jsdom) and `node` project (lint rules, repo hygiene)                                                                      |
| `e2e`                | Playwright (Chromium) against `build` + `preview` and a mock engine: `tests/e2e` and `tests/visual`                                               |
| `e2e:real`           | Playwright project `real` (`tests/real`): the real `lux-engine studio` serving `dist/` (`cargo build -p lux-engine -p lux-recv` first; see below) |
| `e2e:update`         | Regenerate goldens on the host (not authoritative; use `e2e:docker:update`)                                                                       |
| `e2e:docker`         | e2e + visual inside the pinned Playwright image, as CI runs them (needs Docker)                                                                   |
| `e2e:docker:update`  | Regenerate visual goldens in that image (only together with the token/recipe change that needs it)                                                |
| `tauri`              | The Tauri CLI (`pnpm tauri info`, …)                                                                                                              |
| `tauri:stage-engine` | Build `lux-engine` and stage it as the sidecar (`src-tauri/binaries/lux-engine-<triple>`; needed before any desktop build)                        |
| `tauri:dev`          | Stage the engine, then the desktop app with the Vite dev server (hot reload)                                                                      |
| `tauri:build`        | Release engine + desktop bundles                                                                                                                  |
| `tauri:smoke`        | Build `dist/`, stage the engine and run the headless launch check (`src-tauri/scripts/smoke.mjs`)                                                 |

## Run against the real engine

- The app: `pnpm app` at the repo root (builds `dist/`, then `cargo run --release -p lux-engine -- studio --open`).
- Hot reload: `cargo run -p lux-engine -- studio` and `pnpm dev`; the dev server proxies `/ws` and
  `/api` to the engine (`LUX_ENGINE_URL`, default `http://127.0.0.1:7700`), and the page connects by
  itself as if the engine served it.
- End to end: `pnpm e2e:real` (or `pnpm e2e:real` at the repo root, which builds the binaries first).
  `tests/real` drives the Stage editor (geometry and topology edits, undo/redo, save and reopen,
  the live preview, click-to-address, selections, canvases), the patching UI with the real wire
  output received by `tools/lux-recv`, Perform/Show (fader gestures, mute, the show lock across
  two clients, blackout), and the node editor (`graph.spec.ts`: 07 §27.6 tests 2 and 8;
  `graph-editor.spec.ts`: a track graph opened from Perform, palette + auto converter, params,
  live thumbnails and output, subgraph, presets, undo/redo, save/reopen, engine restart).
  `a2.spec` runs the 07 §27.6 exit tests 1 and 3–6, and `clips.spec` launches clips with real
  meters and thumbnails on `examples/neon-garden`, on the CPU and the GPU backend. The WGSL
  shader editor: `shader-editor.spec.ts` (templates reflect clean, typed edits auto-apply) and
  `shader-live.spec.ts` (GPU backend: UTF-16 diagnostic columns after non-ASCII text, apply,
  reflected params in the inspector, pixels on the stream, the Stage viewport and the wire via
  `lux-recv`, a GPU-rejected version keeping the last good program under its banner, undo/redo,
  save/reopen). GPU specs need an adapter (`LUX_REQUIRE_GPU=1` with lavapipe, as in CI);
  `shader-live` is skipped on a CPU-only engine. The M1c-C1 flows: `c1-graph.spec.ts` (edits
  and thumbnails inside an inline subgraph, Materialize keeping the hidden converter's id, node
  presets in the project across a second Studio and a reopen, the perf overlay on the CPU and
  GPU backends, two Studios' thumbnails under the per-session tap budget, a removed track's tap
  ending with `stream.closed`, equal fader heights) and `patching.spec.ts` (controller add and
  adopt).
- Real fixtures (`tests/real/fixtures/`): `engine.ts` starts the engine on a temporary copy of an
  example (`EngineOptions.example`: `first-light` or `neon-garden`; `gpu`: `off`, `auto` or
  `require`; `GPU_WANTED` is `require` when `LUX_REQUIRE_GPU=1`). `probe.ts` is a scripted client
  that negotiates `binary.v1`, `presence`, `meters.v1`, `clips.v1` and `resume.v1` and can send
  `cmd.apply` with an explicit `seq`. `wsProxy.ts` sits between the page and the engine so a test
  can drop the socket mid-gesture.

Details: [`docs/dev/RUNNING.md`](../../docs/dev/RUNNING.md) §0 and §11 (what each editor does
against the engine).

## Editors (M1c part A)

| Mode    | Route      | Views (`src/views/…`) | Engine API                                                                                                                                                                |
| ------- | ---------- | --------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Stage   | `/stage`   | `stage/`              | `cmd.apply` stage commands, `stage.layout`, `stage.pixel_geometry` (LXPG), `stage.emitters`, `stage.selection.resolve`, `stage.canvases`, `patch.lookup`, `pixels` stream |
| Output  | `/output`  | `output/`             | patch commands, `patch.summary/lookup/find/guardrails/fix`, `output.test_pattern/identify/wire_byte/color_order.apply/blackout`, `devices`                                |
| Perform | `/perform` | `perform/`            | mixer commands, `live.set` gestures, `meters` and `clip.*` when the engine advertises `meters.v1` / `clips.v1`                                                            |
| Show    | `/show`    | `show/`               | `sys.config.set {show_lock}`, `output.blackout`, `panic`                                                                                                                  |

The views plug into the shell through `WORKBENCH` (`src/views/index.ts`, docs/dev/M1c-frontend.md
§3.2); Content (the node editor, M1c part B) and Arrange keep the shell's built-in views. The
3D/2D preview renderer lives in `src/viewport/` (WebGL2 reference backend, WebGPU when available,
OffscreenCanvas worker); `/__perf/stage` is its 1 M-pixel perf harness (`tests/e2e/perf.spec.ts`).

### WGSL shader editor (M1c-B3)

Selecting a `user.shader:` node in Content opens its source in the inspector
(`src/views/graph/shader/`, registered in `inspector/paramPanels.ts`; read models and command
builders in `src/model/shader/`).

| Piece                  | Where                                         | Engine API                                                                      |
| ---------------------- | --------------------------------------------- | ------------------------------------------------------------------------------- |
| Editor (CodeMirror 6)  | `ShaderCodeEditor.tsx` (lazy chunk)           | `shader.reflect` as you type (150 ms debounce, one in flight, memoised)         |
| Apply                  | `ShaderEditorPanel.tsx`                       | `set_shader_source` (one envelope per apply; auto 600 ms after a clean reflect) |
| Build banner, problems | `ShaderBuildBanner.tsx`, `ShaderProblems.tsx` | `shader.status`, `shader.enable`, `engine.gpu_retry`; `graph.diagnostics` spans |
| New shader node        | palette templates (`templateHits.ts`)         | `add_shader_node` (Field, Pixel, Image templates)                               |
| Draft and view memo    | prefs `shaderEditor:<project>:<graph>:<node>` | —                                                                               |

Keys in the editor: Ctrl/Cmd+Enter or Ctrl/Cmd+S apply, F8 / Shift+F8 walk the problems,
Escape twice gives the keyboard back to the inspector, Ctrl/Cmd+Shift+E focuses the editor of the
selected shader node. Tests: `src/views/graph/shader/*.test.ts(x)`, `tests/unit/mockShader.test.ts`,
`tests/e2e/shader-editor.spec.ts`, `tests/real/shader-editor.spec.ts`,
`tests/real/shader-live.spec.ts` (the whole flow on the real engine and the wire) and
`tests/visual/shader-editor.spec.ts` (the `/design` "WGSL editor" section).

Playwright uses the Chromium build matching the pinned `@playwright/test`
(`pnpm exec playwright install chromium`). To use a preinstalled browser instead, set
`PW_CHROMIUM_PATH=/path/to/chrome`.

## Layout

```
src/
  app/        entry (main.tsx) + <App>: router provider and route outlet
  routes/     route table ('/' workspace, '/design' living design-system page) + outlet
  router/     tiny typed History-API router (framework plumbing, no app deps)
  design/     tokens.ts, tokens.css.ts (CSS vars), recipes.css.ts, global styles, widgets, /design page
  net/        net worker (owns the WebSocket), EngineClient, JSON-RPC, streams, clock
  preview/    LXB1 parse/reassembly, decode worker, pixel geometry, thumbnails, viewport worker
  state/      Zustand store + slices, doc mirror/pending overlay, LiveBus
  shell/      workspace shell: top bar, modes, panels, status bar, command registry, contributions seam
  model/      typed read models and command builders: stage doc, patch views, mixer doc, ULIDs
  viewport/   3D/2D preview renderer (LXPG, camera, picking, WebGL2/WebGPU backends, worker runtime)
  views/      M1c editors: stage/, output/ (patching), perform/, show/ — contributed via WORKBENCH
eslint-rules/ local ESLint plugin `luxgraph` (no-raw-color, no-raw-shadow) + tests
tests/
  setup/      vitest setup (jest-dom matchers, cleanup)
  node/       node-environment tests (repo hygiene)
  e2e/        Playwright functional tests (mock engine bridge)
  real/       Playwright tests against the real engine binary (project `real`)
  mock-engine/ MockEngine (follows the M1 engine's protocol), LXB1 test encoder
  visual/     Playwright screenshot goldens (VD-1…VD-10, 07 §7.11)
```

Module boundaries, ownership and conventions: [`docs/dev/M1b-frontend.md`](../../docs/dev/M1b-frontend.md).

## Desktop app (Tauri, M1c-B3)

`src-tauri/` is the desktop shell, a separate Cargo workspace (`lux-studio` plus the
`lux-sidecar` crate) so the WebKit dependency tree never reaches engine builds. It loads this
package's `dist/` (`tauri://localhost`), runs the engine as a sidecar (spawn, attach to a running
engine, restart with backoff, crash-loop stop), hands the Studio the endpoint and owner token over
IPC, and asks before quitting while the show is live. Build and test it with the shared target
dir (`CARGO_TARGET_DIR=<repo>/target`), after `pnpm tauri:stage-engine`:

```sh
cd src-tauri
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings                    # and with --features smoke
cargo test --workspace                                                    # includes the sidecar against the real engine
node scripts/smoke.mjs                                                    # the app itself: spawn, attach, restart, quit-keep, quit-stop
```

Studio side: `src/platform/` (the only importer of `@tauri-apps/api`: `DesktopHost` over Tauri
IPC, payload narrowing) and `src/shell/desktop/` (engine chip, start / failure screen, quit
dialog, native menu bridge, owner-token connection, remote pairing through the shell). In the
web build `ShellServices.desktop` is `null` and none of it runs. Running the app: RUNNING.md §0.
