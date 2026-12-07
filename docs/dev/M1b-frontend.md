# M1b — Studio web foundations: layout, ownership, conventions

Scope of wave B (07 §28 "M1 — Studio", Foundations + EngineClient + state sync + shell):
`apps/studio` scaffold, design tokens/recipes and the `/design` page, the EngineClient
(net worker, handshake/resume, RPC, error mapping), state sync (mirror + RFC 6902 patches,
pending overlay, LiveBus, EngineClock), LXB1 preview decoding, and the workspace shell.
Not in this wave: Tauri shell, node editor, stage editor, 3D preview, Perform/Output screens
(wave C). The module layout below is built so they slot in.

Normative inputs: `docs/spec/07-studio-ux.md` (main), `01-engine-runtime-api.md` §10–§12
(protocol: JSON-RPC over `ws[s]://host:7700/ws`, subprotocol `luxgraph.v1`, LXB1 frames §10.8,
auth §15), `00-architecture.md` §16 (design is an acceptance criterion), `ERRATA-review-1.md`
(wins on conflict). Visual reference: `docs/design/prototype/*.dc.html` + `helmet.txt`.

## Toolchain

| Concern       | Choice (pinned in `apps/studio/package.json`)                                          |
| ------------- | -------------------------------------------------------------------------------------- |
| Package mgr   | pnpm 10 workspace (`pnpm-workspace.yaml`, root `pnpm-lock.yaml`), Node ≥ 22.12         |
| Bundler       | Vite 8 (ES-module workers, COOP/COEP headers in dev/preview for `SharedArrayBuffer`)   |
| UI            | React 19, TypeScript 6 strict (+ `exactOptionalPropertyTypes`, `noUncheckedIndexedAccess`) |
| Styling       | vanilla-extract (`*.css.ts`), CSS custom properties generated from `tokens.ts`         |
| State         | Zustand 5 (vanilla store + `useStore` binding), immer for patch application            |
| Lint/format   | ESLint 10 flat config, typescript-eslint `strictTypeChecked` + `stylisticTypeChecked`, react-hooks, local `luxgraph` plugin; Prettier 3 |
| Unit tests    | vitest 5: `unit` project (jsdom, `src/**/*.test.{ts,tsx}`), `node` project (`eslint-rules/**`, `tests/node/**`) |
| E2E / visual  | Playwright 1.63 (Chromium), `tests/e2e` + `tests/visual`, served by `vite preview`     |
| CI            | `.github/workflows/ci.yml` job `studio`: install (frozen lockfile), lint, typecheck, test on ubuntu/macos/windows; e2e on ubuntu |

TypeScript is held at 6.0.x because typescript-eslint 8 supports `<6.1`; move to 7.x when
typescript-eslint does.

## Directory layout and module boundaries

Each top-level folder in `src/` is a module with a public barrel `index.ts`. The mapping to the
names in 07 §3.1 is given in the last column.

| Module          | Contents                                                                                   | May import                                | 07 §3.1 name            |
| --------------- | ------------------------------------------------------------------------------------------ | ----------------------------------------- | ----------------------- |
| `src/router/`   | History-API router: `RouterProvider`, `usePathname`, `useNavigate`, `Link`, `matchRoute`    | —                                         | (plumbing)              |
| `src/design/`   | `tokens.ts`, `theme.ts`, `tokens.css.ts` (`vars`), `recipes.css.ts`, `global.css.ts`, `glass/`, `glow/`, `widgets/`, `DesignSystemPage.tsx` | `router`               | `design/`               |
| `src/net/`      | `net.worker.ts` + `core.ts` (socket owner, LXB1 reassembly + routing), `messages.ts`, `port.ts`; EngineClient, rpc, subscriptions, streams, clock, pairing | `preview` (framework-free: no React/zustand/styles) | `client/`         |
| `src/preview/`  | `lxb1.ts`, `lz4.ts`, `pixelDecoder.ts`, `liveStreams.ts`, `decode.worker.ts`; later pixel geometry, thumbnails, `viewport.worker.ts` | `design` (no React/zustand: worker code) | `preview/`              |
| `src/state/`    | Zustand store + slices (§4.3), doc mirror/patches/pending overlay, LiveBus, EngineClock model | `net`, `preview`                        | `store/`, `live/`       |
| `src/shell/`    | Workspace shell (§6): top bar, modes, panels/docking, status bar, banners/toasts, command registry, palette | `design`, `net`, `preview`, `state`, `router` | `views/shell/`, `commands/` |
| `src/routes/`   | Route table (`/`, `/design`, …) and `RouteOutlet`                                          | `shell`, `design`, `router`               | —                       |
| `src/app/`      | `main.tsx` (entry), `App.tsx`                                                              | everything                                | —                       |

Later modules (wave C+) are added the same way (`src/views/<mode>/`, `src/gen/`, `src/platform/`,
`src/a11y/`, `src/i18n/`) with an entry in `MODULE_DEPS` in `eslint.config.js`.

Rules (enforced by `no-restricted-imports` in `eslint.config.js`, tested in
`eslint-rules/config.test.ts`):

- Cross-module imports use the alias and the barrel only: `import { vars } from '@/design'`,
  never `@/design/tokens.css` or `../design/…`. Inside a module use relative imports.
- A module imports only the modules in its "May import" column. The graph is acyclic.
- Exception: lazy route chunks use dynamic `import('@/design/DesignSystemPage')` (code splitting).
- `src/gen/` (generated protocol types, 01 §10.2) will be importable from every module; it is
  excluded from lint and formatting.

## Ownership (wave B)

Edit only what you own; changes outside it go through the owner (report them as cross-area
changes).

| Owner                 | Owns                                                                                                   |
| --------------------- | ------------------------------------------------------------------------------------------------------ |
| Design-system agent   | `src/design/**`, the `/design` entry in `src/routes/routes.tsx`, `tests/visual/**` (VD goldens)         |
| Engine agent          | `src/net/**`, `src/preview/**`, `src/state/**`, `tests/fixtures/**`, `tests/mock-engine/**`             |
| Shell agent           | `src/shell/**`, `src/app/**`, `src/routes/**` (except the `/design` entry), `src/router/**`, `index.html` |
| Scaffold (tooling)    | `package.json`, configs (`vite`, `tsconfig*`, `eslint.config.js`, `playwright.config.ts`, Prettier), `eslint-rules/**`, `tests/setup/**`, `tests/node/**`, CI job `studio`, this document |

Shared touch points and how to change them:

- **Dependencies:** add with `pnpm -C apps/studio add <pkg>@<exact version>` (exact pins, no
  ranges) and commit the updated root `pnpm-lock.yaml`. Keep dependencies lean and maintained;
  say why in the PR.
- **`StudioState`** (`src/state/store.ts`): the engine agent owns the store; the shell's
  `ui` slice lives in `src/state/ui.ts` and the shell agent requests changes to it.
- **Module graph** (`MODULE_DEPS` in `eslint.config.js`): changing an edge is a reviewed change.

## Conventions

**Design tokens (07 §7, spine §16 — hard requirement).**

- Colours, shadows, filters, radii, blur, motion and typography are defined only in
  `src/design/tokens.ts`. `tokens.css.ts` exposes them as CSS custom properties (`vars.*`);
  `recipes.css.ts` composes glass / bevel / well / glow / press recipes from them.
- `luxgraph/no-raw-color` fails on hex colours, colour functions with literal channels
  (`rgba(0,0,0,.5)`, `oklch(0.7 0.1 200)`) and CSS named colours in colour properties anywhere in
  `src/` except `tokens.ts`. Token-derived colours are fine: `rgb(var(--glow-rgb) / 0.5)`,
  `oklch(from var(--c) l c h / 0.5)`.
- `luxgraph/no-raw-shadow` fails on literal `box-shadow` / `text-shadow` / `filter` /
  `backdrop-filter` values (style objects, JSX attributes, `el.style.*`, `setProperty`, CSS text)
  and literal filter functions (`blur(18px)`) anywhere in `src/` except `tokens.ts` and
  `recipes.css.ts`. Reference-only values (`vars.shadow.panel`, `var(--…)`, `url(#filter)`,
  `none`) are allowed.
- Test files (`*.test.ts[x]`) are exempt from both rules: they assert token values.
- No plain stylesheets in `src/` (`tests/node/hygiene.test.ts`); all styles are `*.css.ts`.
- Engine-driven glows/meters are written imperatively as CSS custom properties per frame (07 §7.4),
  never tweened by CSS and never via React state.
- Low-FX: `data-fx="low"` on `<html>` switches recipes to their solid equivalents (07 §7.6).
- New widgets appear on `/design` in every state (07 §7.7) with goldens in `tests/visual`.

**TypeScript.**

- Strict everywhere, including `exactOptionalPropertyTypes` and `noUncheckedIndexedAccess`.
  `any` is a lint error; use `unknown` and narrow. Non-null assertions are lint errors.
- `erasableSyntaxOnly`: no enums, namespaces or constructor parameter properties; use `as const`
  objects and union types.
- Type-only imports use `import { type X }`. Discriminated unions use a `t` or `kind` tag;
  switches over them are exhaustive (`switch-exhaustiveness-check`).
- Interfaces describing objects that are passed around use function-typed properties
  (`readonly push: (path: string) => void`), not methods, so destructuring is safe.

**Threads (07 §3.3).** The net worker owns the WebSocket; JSON text is forwarded as strings and
parsed on the main thread; binary LXB1 frames are transferred (`ArrayBuffer` transfer list),
never structured-cloned. Worker logic lives in a plain module (`net/core.ts`) that takes its
dependencies (post function, socket factory) as parameters so it is unit-testable; the
`*.worker.ts` file only wires it to the worker global. The app is cross-origin isolated
(COOP/COEP) so `SharedArrayBuffer` is available for the LiveBus; the engine's web server must
send the same headers (checked by `tests/e2e/smoke.spec.ts`).

**Tests.**

- Unit tests sit next to the code (`foo.ts` → `foo.test.ts`); jsdom by default. Node-only tests
  go in `tests/node/`.
- E2E tests run against the production build; they fail on any console error or page error.
- Visual goldens (07 §7.11): viewport 1440×900 at DPR 1, reduced motion, dark scheme, ≤ 0.1 %
  differing pixels; generated on Linux/Chromium; updated only with the token/recipe change that
  motivates them.

**Formatting.** Prettier (`.prettierrc.json`: 120 columns, single quotes, trailing commas, LF).
`pnpm -C apps/studio lint` checks it; run `pnpm -C apps/studio format` before committing.

**Before finishing any change:** `pnpm -C apps/studio lint && pnpm -C apps/studio typecheck &&
pnpm -C apps/studio test` (and `pnpm -C apps/studio e2e` when UI behaviour changes).

## Engine integration (M1 integration wave)

**Protocol types.** Every wire type comes from `src/gen/proto.ts` (+ `compat.ts`, `curves.ts`),
generated from the `lux-api` Rust types (`cargo test -p lux-api --test generated`,
`LUX_UPDATE_GEN=1` to rewrite; never edit by hand). `src/net/protocol.ts` re-exports them with
strict runtime guards (`isHelloResult`, `isDocPatch`, `isLiveStateMsg`, …) that every reply and
notification goes through; a reply that fails its guard is a `ProtocolViolation`. Types the
generator does not cover yet are declared next to their guard there and named in the
integration report (`ProjectOpened`, `ProjectRecovered`, `PairResult`).

**Mock engine.** `tests/mock-engine/MockEngine.ts` follows the M1 engine's behaviour, typed with
the generated types: client ids from 2, `origin.seq` only to the originator, the hub's "current
value on subscribe" for state topics (nothing is pushed without a subscription), live parameter
paths resolved to document paths like `schema::doc_path_for_param` (`/tracks/{t}/mixer/opacity`
→ `/mixer/tracks/{t}/mixer/opacity`, blend index → name), one undo entry per gesture with the
engine's batch label ("Set opacity"), `gesture.end` replying with the `ApplyResult`,
`gesture.preempted {gesture: 0}`, `project.*` over an in-memory disk with `doc.reset
{reason: "project_open"}` and revs restarting at 0, `project.list_recent`. Unit tests, the
shell harness and the mock e2e server all use it (`tests/unit/support/m1aEngine.ts` is a thin
wrapper).

**Startup.** A page served by an engine (`lux-engine studio`, same origin as `/ws`) connects to
that engine by itself. Credentials, in order: the stored device token; a launch-link code
(`#pair=123456`, stripped from the address bar at once, redeemed once for a stored device
token); a local session (`POST /api/v1/pair/local`, granted only to a same-origin page on the
engine's machine and OS user; the session token stays in memory and is re-acquired after an
engine restart); else the pairing screen. A page from a static server (dev server, preview)
connects to the remembered engine or shows the connection screen.

**Real-engine e2e.** `tests/e2e/real-engine.spec.ts` starts `target/debug/lux-engine studio
--port 0` (or `LUX_ENGINE_BIN`) with every per-user directory in a temporary folder, opens the
Studio it serves and checks: connection without pairing, the First Light project, a fader drag
darkening the engine's pixel output (read by a second script client on a raw rgb8 `pixels`
stream) as ONE undo entry, undo/redo, save, reopen. It is skipped when the binary is missing
(`LUX_ENGINE_E2E=1` makes that a failure). Build the engine first: `cargo build -p lux-engine`.
