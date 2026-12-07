# LuxGraph Studio (`apps/studio`)

The operator UI for LuxGraph (spec: [`docs/spec/07-studio-ux.md`](../../docs/spec/07-studio-ux.md)).
This package is the web build: Vite + React 19 + TypeScript (strict), styled with vanilla-extract
from design tokens, state in Zustand. The Tauri desktop shell (07 §2) will wrap the same bundle.

Visual reference: the approved prototypes in [`docs/design/prototype/`](../../docs/design/prototype/).
The design system (07 §7) is a hard requirement: all colours, shadows and filters come from
`src/design/tokens.ts`, and lint fails on anything else.

## Commands

Run from the repo root with `pnpm -C apps/studio <script>`, or from this folder with `pnpm <script>`.
Install once at the repo root: `pnpm install` (one lockfile, `pnpm-lock.yaml`).

| Script              | What it does                                                                                                                                      |
| ------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| `dev`               | Vite dev server on http://localhost:5173 (cross-origin isolated)                                                                                  |
| `build`             | Production build into `dist/`                                                                                                                     |
| `preview`           | Serve `dist/` on http://localhost:4173                                                                                                            |
| `lint`              | ESLint (type-aware, design-token rules, module boundaries) + `prettier --check`                                                                   |
| `lint:fix`          | ESLint `--fix` + `prettier --write`                                                                                                               |
| `format`            | `prettier --write .`                                                                                                                              |
| `typecheck`         | `tsc -b` over app, tooling and e2e projects                                                                                                       |
| `test`              | vitest: `unit` project (jsdom) and `node` project (lint rules, repo hygiene)                                                                      |
| `e2e`               | Playwright (Chromium) against `build` + `preview` and a mock engine: `tests/e2e` and `tests/visual`                                               |
| `e2e:real`          | Playwright project `real` (`tests/real`): the real `lux-engine studio` serving `dist/` (`cargo build -p lux-engine -p lux-recv` first; see below) |
| `e2e:update`        | Regenerate goldens on the host (not authoritative; use `e2e:docker:update`)                                                                       |
| `e2e:docker`        | e2e + visual inside the pinned Playwright image, as CI runs them (needs Docker)                                                                   |
| `e2e:docker:update` | Regenerate visual goldens in that image (only together with the token/recipe change that needs it)                                                |

## Run against the real engine

- The app: `pnpm app` at the repo root (builds `dist/`, then `cargo run --release -p lux-engine -- studio --open`).
- Hot reload: `cargo run -p lux-engine -- studio` and `pnpm dev`; the dev server proxies `/ws` and
  `/api` to the engine (`LUX_ENGINE_URL`, default `http://127.0.0.1:7700`), and the page connects by
  itself as if the engine served it.
- End to end: `pnpm e2e:real` (or `pnpm e2e:real` at the repo root, which builds the binaries first).

Details: [`docs/dev/RUNNING.md`](../../docs/dev/RUNNING.md) §0.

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
  shell/      workspace shell: top bar, modes, panels, status bar, command registry
eslint-rules/ local ESLint plugin `luxgraph` (no-raw-color, no-raw-shadow) + tests
tests/
  setup/      vitest setup (jest-dom matchers, cleanup)
  node/       node-environment tests (repo hygiene)
  e2e/        Playwright functional tests (mock engine bridge; real-engine.spec.ts is superseded by real/)
  real/       Playwright tests against the real engine binary (project `real`)
  mock-engine/ MockEngine (follows the M1 engine's protocol), LXB1 test encoder
  visual/     Playwright screenshot goldens (VD-1…VD-10, 07 §7.11)
```

Module boundaries, ownership and conventions: [`docs/dev/M1b-frontend.md`](../../docs/dev/M1b-frontend.md).
