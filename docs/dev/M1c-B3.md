# M1c part B3: the WGSL shader code editor and the Tauri desktop shell

Branch `claude/m1c-b3`, from `main` after M1c A2 (Perform live/sync), B1 (WGSL shader nodes on the
GPU, `docs/dev/M1c-B1-shaders.md`) and B2 (node editor, `docs/dev/M1c-B2-node-editor.md`).

Two deliverables:

1. **The WGSL shader code editor** (07 §8.11) in the node inspector for `user.shader:` nodes, and
   a way to create shader nodes from starter templates.
2. **The Tauri 2 desktop shell** (07 §2, M1-plan rows S6 / 07-4): SidecarManager
   (spawn / attach / restart through the runtime file), quit with the show running,
   single-instance, window state, native menus, secure defaults, CI on three OSes and smoke tests.

Owner keys: **editor** and **desktop** (file ownership in §5).

**Skeleton convention (as in B2):** a body that is not written yet is
`throw new Error('owner: <key> agent')` in TypeScript and `unimplemented!("owner: <key> agent")`
in Rust (the two Rust crates carry `#![expect(clippy::unimplemented, …)]` at the root; the
expectation fails the lint once the owner removes the last skeleton, so the attribute must go
with it). Nothing skeletal is reachable at runtime: `PARAM_PANELS` stays empty, `main.tsx` does
not call `@/platform`, and the desktop binary is not part of any existing test. The app builds,
lints, typechecks and passes its tests.

**User decisions that apply everywhere:** no brightness or strobe caps anywhere (shader ranges
are UI defaults, never limits; loop guards are hang protection the user can raise, M1c-B1 §7.1);
users are unlimited (no limit on shader nodes, source size, templates); not a Jinx! clone —
borrow from TouchDesigner (GLSL TOP editor with live error lines), Shadertoy (compile-on-pause,
last good frame kept), VS Code (problems list, F8), then go further (live reflected params,
build-state banner with the GPU guard, ghost-previewed templates).

---

## 1. Scope

| Brief item | Spec | Owner | Where |
|---|---|---|---|
| Code editor in the inspector for `user.shader:` nodes | 07 §8.11, B2 §4.4 seam | editor | `src/views/graph/shader/ShaderEditorPanel.tsx`, `ShaderCodeEditor.tsx` |
| WGSL highlighting, `//! lux.*` directive awareness, completions | 07 §8.11, 02 §10.3, B1 §1.1 | editor | `wgslLanguage.ts`, `shaderCompletions.ts`, `src/model/shader/directives.ts` |
| Live reflect as you type (debounced, stale dropped) | 07 §8.11 | editor | `src/model/shader/reflect.ts`, `useShaderReflect.ts` |
| Inline diagnostics with exact UTF-16 spans: squiggles, gutter, hover, problems list | 07 §8.11, §21.4; B1 §2 step 7 | editor | `src/model/shader/spans.ts`, `shaderLint.ts`, `ShaderProblems.tsx` |
| Apply / hot reload, one undo entry per apply, live apply on pause | 07 §8.11 (600 ms), 02 §10.4 | editor | `src/model/shader/apply.ts`, panel |
| Params / ports re-reconcile in the inspector and on the canvas | 02 §10.3, B2 G2 | editor (verifies; the B2 catalogue refetch does the work) | `graphApi.ts` (`graph.node_types`) |
| Last-good program surfaced (rejected build banner), GPU suspect + `shader.enable`, CPU backend | 02 §10.4 F3, B1 §7.2, §14 item 3 | editor | `ShaderBuildBanner.tsx`, `src/model/shader/status.ts`, `useShaderStatus.ts`; engine `shader.status` (§2.2) |
| Create a shader node: palette "New shader node" with Field / Pixel / Image templates | 07 §8.2 | editor | `src/model/shader/templates.ts`, `templateHits.ts`, palette seam (§3.8) |
| Keyboard paths, accessible names, no keyboard trap | 07 §22 | editor | §3.10 |
| Black-glass styling | 07 §7 | editor | `shaderEditor.css.ts` (tokens only) |
| Editor state persisted per node | 07 §4.9 | editor | `src/model/shader/persist.ts` |
| Large sources stay responsive | 07 §23 | editor | §3.11 |
| Tauri 2 app, SidecarManager spawn / attach / restart with backoff, status | 07 §2.1–§2.2, M1-plan 07-4 | desktop | `apps/studio/src-tauri/**` |
| Quit with the show running | 07 §2.2 | desktop | `src-tauri/src/quit.rs`, `src/shell/desktop/QuitDialog.tsx` |
| Single instance, window state, native menus mapped to Studio commands | 07 §2.1 | desktop | `src-tauri/src/{lib,menu}.rs`, `src/shell/desktop/menuBridge.ts` |
| Studio web build in the webview, `tauri://localhost` origin, auth to the engine | 07 §2.1–§2.3, 01 §15 | desktop | `tauri.conf.json`, `src/platform/tauri.ts`, `src/app/main.tsx` |
| Secure defaults: CSP, capabilities, command allowlist | 07 §2.2, 01 §15.1 | desktop | `tauri.conf.json`, `capabilities/main.json`, `build.rs` |
| Engine binary packaged as a sidecar | 07 §2.2 (`externalBin`) | desktop | `scripts/stage-engine.mjs`, `bundle.externalBin` |
| CI jobs on ubuntu / macOS / Windows, smoke tests | M1-plan §3 | desktop | `.github/workflows/ci.yml` (`desktop` jobs), §4.9 |

---

## 2. Engine API inventory (shader editor)

### 2.1 Present (B1 / B2)

| Need | Method / command | Shape (`src/gen/proto.ts`) | Notes for the editor |
|---|---|---|---|
| Reflect a source without changing anything | `shader.reflect {source}` | `ShaderReflectResult {ty?, descriptor?, diagnostics: Diagnostic[]}` | `ty` absent ⇔ the source does not reflect. `descriptor` is the `nodes.ts` `NodeDescriptor` JSON. The engine caches prepared types and trims the cache (`SHADER_CACHE_SLACK`). Permission `read`. |
| Diagnostics with spans | every `Diagnostic` | `span?: SourceSpan {line, col, len}` | 1-based line, 1-based **UTF-16** column, UTF-16 length (0 = point). Lines are split on `\n` only (`source_map.rs`), so `\r` counts as a column. Codes: `E0701` (parse, validation, directive, signature, type mismatch, legacy `@param` with a migration hint), `W0703` (unknown directive / attribute, unused frame input), `I0705` (notes, e.g. `ctx.normal` is zero), `E0706` (Compute flavour not executable in M1), `E0707` (Image output larger than the adapter allows). A span inside the generated prelude is reported at line 1 with a note. |
| Change a node's source | `cmd.apply` `{kind: "graph", args: {op: "set_shader_source", graph, node, source, params?}}` | `GraphCommand::SetShaderSource` | The engine re-prepares the source, recomputes `ty` and reconciles params (`params` absent: keep same-name compatible values, prune removed, default new; B1 §6). The inverse records the full previous `(source, params)`, so **one envelope = one exact undo entry**. An invalid source is rejected (`ValidationReason::TypeMismatch` at `/graphs/g/nodes/n/params/source`, message `E0701: <reflection errors with [line:col]>`); the previous source keeps running. |
| Create a shader node | `cmd.apply` `{op: "add_shader_node", graph, id?, source?, file?, pos, params?, label?, index?}` | `GraphCommand::AddShaderNode` | The engine computes `ty` (clients never send `user.shader:<sha>`). Inverse `RemoveNode`. A client ULID in `id` makes it ghostable (07 §4.5). |
| Descriptor of the graph's shader types | `graph.node_types {graph}` | `GraphNodeTypesResult {types, diagnostics}` | Built-ins plus the graph's user types (inline subgraphs included); the B2 `graphApi.ts` store refetches it when the graph's shader nodes change, which is what re-reconciles the inspector rows and the canvas ports after an apply. |
| Node diagnostics on a graph that is not playing | `graph.diagnostics {graph}` | `GraphDiagnosticsResult` | `E0501` on the CPU backend; `W0704` suspect; GPU rejections (`E0701` / `E0707`, message starts `GPU pipeline rejected shader`); hot-reload file rejections. |
| Re-enable a GPU-suspect shader | `shader.enable {ty}` | `ShaderEnableResult {was_suspect}` | Permission `doc.edit`. `invalid_params` for a type no graph uses. |
| Retry the GPU after a loss | `engine.gpu_retry` | `GpuRetryResult {started, detail}` | Permission `live.output`. |
| Backend in use | `engine.status.backend` | `{kind: cpu \| gpu, …}` | Shader nodes are GPU-only (`E0501` black on the CPU). |
| Undo / redo | `undo`, `redo`, `history.*` | | A `set_shader_source` undo restores source **and** params. |

### 2.2 Added by this run (implemented, tested, generated)

| # | Item | Shape | Files |
|---|---|---|---|
| S1 | **`shader.status {graph}`** (read): how each top-level shader node of a graph runs | `ShaderStatusParams {graph}` → `ShaderStatusResult {backend: RenderBackendKind, nodes: ShaderNodeStatus[]}`; `ShaderNodeStatus {node, ty, state: ShaderBuildState, diagnostics: Diagnostic[]}`; `ShaderBuildState = "ok" \| "invalid" \| "cpu_backend" \| "suspect" \| "rejected_last_good" \| "rejected_black"`, precedence in that order after `invalid`. `diagnostics` are the ones behind the state plus hot-reload file rejections; `invalid` carries the reflection errors with spans. Unknown graph → `InvalidParams`. Permission `read`. | `lux-api` `proto.rs`, `schema.rs`, `control.rs` (`RequestBody::ShaderStatus`), `session.rs`; `lux-engine` `graph_fixes.rs` (`shader_status`, 3 unit tests), `service/control.rs` (handler, `graph_backend()` shared with `graph.diagnostics`), `tests/shader_api.rs` (over the WebSocket) |
| S2 | Machine-checkable rejection wording | `gpu_show::codes::SHADER_LAST_GOOD_SUFFIX` / `SHADER_BLACK_SUFFIX`, used by both producers (`compile.rs` fallback, `gpu_show.rs` no-fallback) and by S1's classifier, so "last good version running" (02 §10.4 F3) is never guessed from free text on the client | `lux-engine` `gpu_show.rs`, `compile.rs` |
| S3 | TS command mirror | `GraphOp` gains `add_shader_node` and `set_shader_source.params?` | `src/model/graph/commands.ts` (additive) |

Regenerate with `LUX_UPDATE_GEN=1 cargo test -p lux-api --test generated`. The TS views are
re-exported from `@/model` (`src/model/shader/index.ts`).

Why a new method instead of parsing `graph.diagnostics`: the editor needs one typed answer to
"what is this node running right now" (last good, black, suspect, CPU), which combines the
stored source, the shader guard's suspect set, the installed show's rejections and the
backend. Deriving it client-side would mean string-matching messages and re-implementing the
precedence; S1 keeps that in the engine, next to the code that produces the states.

### 2.3 Gaps and decisions (not implemented here)

| # | Gap | Effect | Decision for B3 | Proposed shape (later) |
|---|---|---|---|---|
| R1 | A rejected `set_shader_source` returns a flattened message, not structured diagnostics | the editor cannot place squiggles from a rejection | Apply is enabled only when the latest `shader.reflect` of **exactly the editor text** has no errors (reflect and the command use the same `prepare`, so they agree). If a rejection still arrives (a different engine version, a race with another client), the editor shows the message in the banner and re-reflects the text to place the spans. | `LuxError.data.diagnostics: Diagnostic[]` on `TypeMismatch` from `prepare_shader` |
| R2 | `graphApi.ts` `parseDiagnostic` drops `span` | node badges cannot jump to the error line | editor adds `span` to the parsed shape (additive change to the B2 file) so "Open shader editor at error line" (07 §21.4) works from the node badge | — |
| X1 | Graph commands cannot address inline subgraphs (B2 X1) | `set_shader_source` / `add_shader_node` only reach document graphs | the editor is **read-only inside an inline subgraph** with the reason "Shader nodes inside an inline subgraph are edited in its library graph or after exploding it"; browsing, reflect and diagnostics still work | B2 X1 `at: Vec<NodeId>` on node commands |
| R3 | `shader.status` lists top-level nodes only | status of shader nodes inside inline subgraphs | consistent with X1: those editors are read-only and show reflect diagnostics only | `at` chain as X1 |
| R4 | Compute flavour reflects but is `E0706` in M1 | — | no Compute template; a Compute source shows the E0706 info in the problems list | — |
| R5 | Last good versions are per engine process (B1 §14 item 3) | after an engine restart a rejected source is black (`rejected_black`) | the banner says so explicitly ("no earlier version has run in this session") | — |

---

## 3. Shader code editor (owner: editor)

### 3.1 Library: CodeMirror 6

**Decision: CodeMirror 6** (`@codemirror/{state,view,language,commands,search,autocomplete,lint}`,
`@lezer/highlight`, pinned exact versions, installed by this run), with an in-repo WGSL language.
07 §8.11 names it; the alternatives were measured against it:

| | CodeMirror 6 | Monaco |
|---|---|---|
| Size | ~150 KB min+gz for the packages above, tree-shaken; loaded lazily with the editor chunk (`React.lazy`), so the main and `/perform` / `/show` chunks (07 §2.3 ≤ 400 KB budget) do not grow | ~2–4 MB plus language workers; workers need `worker-src blob:` and a loader config |
| Offline | ES modules bundled by Vite; no CDN, no runtime fetch | bundleable, but its default loader fetches from a CDN and must be rewired |
| Accessibility | `contenteditable` with real text, screen-reader friendly, `EditorView.contentAttributes` for `aria-label`, documented keyboard model, Escape-then-Tab to leave (no trap) | good, but its own virtualised DOM and accessibility mode switch |
| Theming | plain DOM classes: styled with vanilla-extract from tokens (lint-enforced, 07 §7.1) | its own theme JSON with raw colours (breaks the token rule) |
| Touch / WebKitGTK | works in WebKitGTK and WKWebView (the Tauri webviews) | heavier, historically weaker on Safari/WebKit |
| WGSL | no maintained grammar → in-repo `StreamLanguage` (§3.3) | built-in WGSL Monarch grammar (the one advantage) |
| Diagnostics | `@codemirror/lint` `setDiagnostics` with exact ranges, gutter, tooltips | `setModelMarkers` |

The WGSL grammar is the only point in Monaco's favour, and a WGSL tokenizer is small and fully
under our control (it also has to understand our `//! lux.*` directives, which no grammar does).

### 3.2 Modules

```
src/model/shader/                 pure (no React, no store, no CodeMirror)
  spans.ts                        LineIndex, spanToRange / rangeToSpan (UTF-16, `\n` lines, clamped)
  directives.ts                   scanDirectives: tokens of `//! lux.*` lines (highlighting, completions, outline)
  templates.ts                    Field / Pixel / Image starter sources
  reflect.ts                      ReflectScheduler (debounce, one in flight, stale drop, LRU memo), parseReflectResult
  status.ts                       parseShaderStatus, bannerFor (state → banner model)
  persist.ts                      ShaderEditorMemo per node, memoKey, parseMemo
  apply.ts                        setShaderSourceOp, addShaderNodeOp, applyBlocker, AUTO_APPLY_MS
  index.ts                        barrel + generated re-exports (exported from `@/model`)
src/views/graph/shader/           React + CodeMirror
  ShaderEditorPanel.tsx           the PARAM_PANELS contribution (composition, read-only reasons, persistence)
  ShaderCodeEditor.tsx            EditorView host (lazy chunk), imperative handle (reveal span, replace text)
  wgslLanguage.ts                 StreamLanguage + HighlightStyle (token classes)
  shaderLint.ts                   engine diagnostics → @codemirror/lint
  shaderCompletions.ts            directive grammar, WGSL, prelude, Params members
  ShaderProblems.tsx              problems list (roving tabindex)
  ShaderBuildBanner.tsx           build state banner with Enable / Retry GPU / Show problem
  templateHits.ts                 palette hits for the templates (reflected descriptors)
  useShaderReflect.ts             scheduler binding over EngineClient
  useShaderStatus.ts              `shader.status` cache (graphApi pattern)
  shaderEditor.css.ts             (to be created) black-glass editor theme from tokens
```

Registration (in the change that makes it render, B2 rule):
`PARAM_PANELS.push`-equivalent entry in `inspector/paramPanels.ts`:
`{id: 'wgsl', matches: (ty) => ty.startsWith('user.shader:'), component: ShaderEditorPanel, hidesParams: ['source', 'file']}`,
and the temporary `ShaderSourceField` in `NodeInspector.tsx` is removed in the same change.

### 3.3 WGSL language, directives, completions

* **Tokenizer** (`StreamLanguage`, line-based, incremental, state = block-comment depth +
  "inside directive line"): WGSL keywords and reserved words (current W3C list), type
  constructors (`f32`, `vec4<f32>`, `vec4f`, `mat4x4f`, `array`, `atomic`, `ptr`, texture and
  sampler types), attributes (`@group`, `@binding`, `@compute`, `@workgroup_size`, …), builtin
  functions, numbers with suffixes (`1u`, `0x1Fi`, `1e-3f`, `1h`), nested `/* */` comments, line
  comments, and the LuxGraph prelude (`LuxCtx` and its fields, `lux_sample`, `lux_sample_level`,
  `lux_load`, `lux_hash`, `lux_noise`, `lux_audio_band`, … exactly the names `prelude.wgsl`
  exports; a unit test reads the prelude source from the repo and fails when a helper is missing
  from the list).
* **Directive lines** use `scanDirectives` roles (`marker`, `kind`, `name`, `type`, `attr`,
  `string`, `number`): `//!` dim, `lux.param` accent, the name as a definition, the type as a
  type. Unknown kinds and legacy `@param` get the `invalid` style locally (the engine's W0703 /
  E0701 then squiggles them with its message).
* **Completions:** after `//! lux.` the kinds; after `lux.param NAME :` the types and, after the
  type, `= default` and attribute snippets (`range(${min}, ${max})`, `label("${}")`,
  `unit(…)`, `curve(…)`, `doc("…")`); `lux.node` attributes; `ctx.` → `LuxCtx` fields; `params.`
  → the source's own `struct Params` members (local parse); otherwise keywords, types, builtins,
  prelude. All local; no engine round trip.
* **Highlight style** maps tags to token classes in `shaderEditor.css.ts` (syntax colours are
  tokens; add `color.syntax.*` tokens in `tokens.ts` with VD-10 contrast ≥ 4.5:1 on the editor
  well).

### 3.4 Spans

`LineIndex(text)` precomputes `\n` line starts. `spanToRange` maps `{line, col, len}` to
`[start(line) + col − 1, … + max(len, tokenLength)]`, clamped to the line and the text; `len = 0`
widens to the identifier at the point (else one character) so every diagnostic is visible. The
editor sets `EditorState.lineSeparator.of('\n')`: CodeMirror then keeps `\r` as text, the
document string equals the engine's source byte for byte (its sha256 is the node type), and
lines agree with `source_map.rs`. Tests: ASCII, BMP (é), astral (emoji, 2 code units),
CRLF sources, spans past the end, `len = 0`, the last line without `\n`; plus one property
test (fast-check) that `rangeToSpan ∘ spanToRange` is the identity on in-range spans.

### 3.5 Reflect, apply, undo

```
keystroke ──► text T ──150 ms──► shader.reflect(T) ──► ReflectState{done, T, result}
                                     (one in flight; a newer T waits; answers for ≠ current T dropped)
                                           │ errors? ── yes ─► squiggles + problems, Apply disabled (reason)
                                           ▼ no
           auto-apply on and 600 ms since last keystroke, or Apply (Ctrl/Cmd+Enter, Ctrl/Cmd+S)
                                           ▼
                      cmd.apply [set_shader_source {graph, node, source: T}]   (one envelope)
                                           ▼
           doc.patch: node.ty + params change ─► graph.node_types refetch ─► rows/ports reconcile
           shader.status refetch on `diag` ─► banner (ok / rejected_last_good / …)
```

* **Undo granularity:** each apply is one envelope, so one engine undo entry ("Edit shader").
  Inside the editor, Ctrl/Cmd+Z is CodeMirror's text history (keystroke granularity); outside it
  (canvas focus, menu) it is the engine's undo. This is the TouchDesigner / VS Code model and
  is stated in the editor's keyboard help.
* **External changes** (engine undo, another client, hot reload from the `.wgsl` file): when the
  applied source changes and the editor has no unapplied draft, the text is replaced with the
  selection mapped through the change; with a draft, a banner offers "Load the new source" /
  "Keep my edits" (the memo's `base` tells which source the draft started from).
* **Auto-apply** is on by default (07 §8.11 "live recompile on pause-typing (600 ms)") and is a
  per-node toggle in the toolbar (persisted). Show mode and the show lock make the editor
  read-only with the reason (B2 `useEditBlock`).
* **Pending state:** no prediction (the type is computed by the engine); the toolbar shows an
  "Applying…" chip until the `doc.patch` arrives, then "Applied" for 1 s. A rejection is
  reported through `reportFailure` (toast + banner) and the draft stays.
* **Never sent:** a text equal to the applied source; a text whose latest reflect has errors.

### 3.6 Reconciliation in the inspector and on the canvas

The editor sends no param edits of its own. After an apply the node's `ty` changes; B2's
`graph.node_types` store refetches (its trigger is a change of the graph's shader types), so
`NodeInspector` renders the new descriptor's rows (kept values stay, new ones show defaults, B1
§6) and `NodeCard` shows the new ports; edges into ports that no longer exist get the engine's
dangling-edge diagnostics with B2's quick-fixes. The editor's tests assert this end to end on
the mock engine and on the real engine.

### 3.7 Build state, GPU guard, CPU backend

`useShaderStatus` reads `shader.status` (S1) and `bannerFor` turns it into one banner:

| State | Banner | Actions |
|---|---|---|
| `rejected_last_good` | ⚠ "Last good version running — the GPU rejected this version" + the driver message | Show problem |
| `rejected_black` | ⛔ "Renders black — the GPU rejected this version and no earlier version ran in this session" | Show problem |
| `invalid` | ⛔ "The stored source does not compile — the node renders black" | (problems list holds the spans) |
| `suspect` | ⚠ "Suspected of losing the GPU — renders black until enabled" | **Enable** → `shader.enable {ty}` (doc.edit; disabled read-only with reason) |
| `cpu_backend` | ⓘ "The engine renders on the CPU — shader nodes are GPU-only and render black" | **Retry GPU** → `engine.gpu_retry` |

Glass well (`recipes` `well`) with a status chip whose glow is driven by the state (07 §7.4: the
engine's data, not decoration), glyph + text (VD-10), `role="alert"` for errors else
`role="status"`.

### 3.8 Creating shader nodes

The palette (B2 `NodePalette.tsx`, panels-owned; additive seam) lists the three templates as hits
("Field shader", "Pixel shader", "Image shader", category chip "Shader", searchable by `shader`,
`wgsl`, `new`, the flavour name). `useShaderTemplateDescriptors` reflects each template once per
connection, so a template hit has a real `NodeDescriptor`: the ghost preview, the port signature
and wire drop classes work as for built-ins. Enter creates it in one envelope (`add_shader_node`
with a client ULID, plus `connect` when opened from a wire), selects it and focuses its editor.
Templates (Field: animated gradient with `gain`/`speed`/`color` params; Pixel: chaser over
`strand_u` with a frame input; Image: plasma with `size(512, 512)` and a texture input) are
documented inline and must reflect clean on the real engine (real e2e asserts it).

### 3.9 Persistence

`ShaderEditorMemo` per node in prefs (`shaderEditor:<projectKey>:<graph>:<node>`): unapplied
draft + its base, selection, scroll, folds, auto-apply, problems open. Written throttled
(500 ms) and on unmount; parsed defensively; a memo whose node no longer exists is dropped on
the next write of that project. Drafts survive inspector switches, mode switches and reloads.

### 3.10 Keyboard and accessibility

| Key | Action |
|---|---|
| Ctrl/Cmd+Enter, Ctrl/Cmd+S (editor focused) | Apply now |
| F8 / Shift+F8 | next / previous problem (reveals and selects the range) |
| Ctrl+Space | completions |
| Ctrl/Cmd+F, Ctrl/Cmd+G | search, next match (`@codemirror/search`) |
| Escape | close a popup; a second Escape releases focus to the inspector (no trap, 07 §22.1) |
| Ctrl/Cmd+Shift+E (inspector) | focus the code editor |

The editor's content has `aria-label="WGSL source of <node label>"` and `aria-describedby` the
banner and the problems count; the problems list is a listbox with roving tabindex; counts are
announced politely; every state has a glyph and text.

### 3.11 Large sources

CodeMirror renders only the viewport; the tokenizer is incremental; reflect is debounced with
one request in flight; `LineIndex` is built once per reflected text (O(n)) and lookups are
O(log n); diagnostics are capped at what the engine sends (no client cap on the source).
Perf test (vitest + jsdom is not representative, so Playwright): a 10 000-line source — typing
keeps p95 input latency < 16 ms, a reflect round trip does not block input, scrolling to the end
renders within one frame.

### 3.12 Mock engine

`tests/mock-engine/mockShader.ts` (editor): a deterministic reflector good enough for e2e —
flavour detection (`fn field|pixel|image`), `struct Params` members, `//! lux.param` parsing
into descriptor params, `E0701` with spans for unbalanced braces / missing flavour / an
undeclared identifier from a small fixed list, `W0703` for unknown directives; `ty` =
`user.shader:` + sha256 (node `crypto`); `shader.status` from scripted states
(`mock.setShaderState(node, state)`), `shader.enable`; `add_shader_node` /
`set_shader_source` with reconcile and exact inverses in `mockGraph.ts`.

---

## 4. Tauri desktop shell (owner: desktop)

### 4.1 Location and workspace isolation

**Location: `apps/studio/src-tauri/`**, the path 07 §2.2 and §3.1 name (`apps/studio/src-tauri/
src/sidecar.rs`). It is the Tauri convention (`frontendDist: ../dist`, `beforeBuildCommand:
pnpm build` in the Studio package), so the desktop app and the web build are one package and
can never drift.

**Separate Cargo workspace** (its own `[workspace]` in `src-tauri/Cargo.toml`, its own
`Cargo.lock`): the root workspace lists its members explicitly and never includes it, and a
package with its own `[workspace]` table is its own root, so cargo never walks up into the
engine workspace. Consequences:

* `cargo build` / `clippy --workspace` / `test` at the repo root never compile WebKitGTK, soup,
  javascriptcore or Tauri; engine CI and engine contributors need no system packages.
* The desktop workspace shares the target dir (`CARGO_TARGET_DIR=<repo>/target`), so common
  crates (serde, tokio …) are reused when the features match.
* It does **not** depend on engine crates. The runtime-file contract is mirrored in
  `lux-sidecar::runtime_file` (20 lines) and pinned by the real-engine integration test; a path
  dependency on `lux-api` would drag axum/specta/naga-adjacent crates into the shell for one
  struct.

Members:

| Crate | Path | Contents | Depends on |
|---|---|---|---|
| `lux-sidecar` | `src-tauri/sidecar` | runtime file, pure state machine, detached process control, health probe, logs, `SidecarManager` thread | serde, thiserror, tracing, ureq (no TLS), libc / windows-sys — **no Tauri, no WebKit** |
| `lux-studio` | `src-tauri` | Tauri app: commands, events, menus, quit flow, smoke hook | lux-sidecar, tauri 2.13, tauri-plugin-single-instance, -window-state, -dialog |

`lux-sidecar` builds and tests on every OS without a webview, which is where the logic lives.

### 4.2 Verified on this machine (before committing to the design)

* System packages: `libwebkit2gtk-4.1-dev` (2.52.6), `libsoup-3.0-dev` (3.4.4),
  `libjavascriptcoregtk-4.1-dev`, `librsvg2-dev`, `libayatana-appindicator3-dev`,
  `libxdo-dev`, `patchelf`, `webkit2gtk-driver` (`WebKitWebDriver`), `xvfb` install cleanly
  with apt.
* The skeleton workspace (`lux-studio` + `lux-sidecar`, tauri 2.13.0, the three plugins) builds,
  `cargo clippy --workspace --all-targets --locked -- -D warnings` (also `--features smoke`) and
  `cargo test --workspace` pass, `cargo fmt --check` is clean.
* A throwaway probe app with **this design's exact security config** (CSP, COOP/COEP/CORP
  headers, `freezePrototype`, capability-scoped app commands via `AppManifest`) run under
  `xvfb-run` against a real `lux-engine run --sidecar --port 0`:
  * IPC works with the COEP headers (`invoke` of an app command granted by the capability);
  * the page origin is `tauri://localhost`; the engine accepts the WebSocket from it
    (`DEFAULT_ORIGINS`) and `session.hello` with the owner token succeeds;
  * `isSecureContext` is true, `crypto.subtle` and IndexedDB exist (the pairing token store
    works), WebGL2 is available, WebGPU is not (expected on WebKitGTK, 07 §2.4);
  * **`crossOriginIsolated` is false** on WebKitGTK's custom scheme, so `SharedArrayBuffer`
    is absent. The Studio does not require it (the LiveBus uses `postMessage` transfer), so
    nothing changes; the headers stay for WebView2/WKWebView. Recorded for 07 §2.4 VERIFY.

### 4.3 How the webview loads the Studio and authenticates

* **Bundled assets** (`frontendDist: ../dist`, served on `tauri://localhost`, Windows
  `http://tauri.localhost`), not the engine-served web UI. Reasons: the shell must show the
  Studio while the engine is starting, failed or remote (07 §2.2 failure screen); IPC is
  granted only to local bundled content (no `remote.urls` in any capability); the shell and
  the Studio are version-locked in one bundle. The engine keeps serving the web build for
  browsers and tablets (07 §2.3).
* **Auth:** the webview calls `engine_endpoint` → `{url, token, spawnedByUs}` (the local owner
  token from the runtime file, role admin), and connects with
  `createEngineConnection({url, authMode: 'token', tokenStore: memoryTokenStore(token)})`.
  The token is held in memory only: never in a URL, `localStorage`, IndexedDB or logs (01
  §15.1; `Secret` redacts it in Rust `Debug`). On `sidecar://event {type: attached}` (engine
  restarted: new token) the Studio fetches the endpoint again and reconnects.
* **Remote engines** (`External`): the user enters a URL; pairing (`POST /api/v1/pair`) is
  done by the shell (`engine_pair`, no `Origin` header: the engine treats it as a non-browser
  client; the webview's origin is not the engine's and the engine sends no CORS headers); the
  device token is stored by the Studio's encrypted IndexedDB store, keyed by engine host, as in
  the web build.
* `main.tsx` (shared, additive): `if (inDesktopShell())` build the services with
  `desktop: createTauriDesktopHost()` and connect through the endpoint; otherwise the existing
  web flow, unchanged. `ShellServicesOptions` / `ShellServices` gain `desktop: DesktopHost |
  null` (shared, additive).

### 4.4 SidecarManager

```
Probing ──runtime file valid & pid alive & /health ok──► Attached{spawned_by_us:false}
Probing ──no file / stale──► Spawning ──runtime file of our pid + /health ok within 10 s──► Attached{spawned_by_us:true}
Spawning ──timeout / exit 0,2,3,4,5 / spawn error──► Failed(reason, log tail)    "Start" / "Start in safe mode" / log
Attached ──exit≠0 or /health fails 3× (1 s apart), spawned_by_us──► Restarting{n} ──backoff 1 s, 2 s, 4 s──► Spawning
Restarting ──more than 3 restarts within 120 s──► Failed(CrashLoop)
Attached ──exit 0 (sys.shutdown)──► Stopped                                       "Start engine"
Attached (not ours) ──/health fails 3×──► Probing (re-attach to whatever runs next, re-probing for 10 s; never respawn an install engine)
any ──"Connect to remote engine…"──► External{url}
```

* **Pure machine** (`machine.rs`): `step(Input, now) -> Vec<Action>` with injected time;
  actions are `Probe`, `Spawn{safe_mode}`, `CheckHealth`, `Terminate`, `WakeAt`, `Emit`.
  Unit tests cover every edge above, the window arithmetic and the backoff sequence.
* **Supervisor thread** (`manager.rs`, `lux-sidecar`): performs actions, waits on a `Condvar`
  with the next deadline (no sleeps), polls `Child::try_wait` each tick for spawned engines,
  publishes events through the sink (`app.emit("sidecar://event", …)`).
* **Spawn** (`process.rs`): `lux-engine studio --sidecar --port 0 [--project P] [--safe-mode]`
  (`--sidecar`: API only, no web UI, no browser, no launch link; §8);
  Unix `process_group(0)`, Windows `CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS |
  CREATE_NO_WINDOW`; stdin null; stdout + stderr **appended to a log file**
  (`<app_log_dir>/engine/engine-<ts>-<pid>.log`, last 10 kept). Not a pipe: the engine must
  outlive the Studio (quit keeping the show running), and a pipe would break when the shell
  exits. Readiness = the runtime file whose `pid` is the child's appears in the runtime dir
  and `/health` answers (the stdout announce line is in the log for humans).
* **Engine exit codes** (RUNNING §7): 0 clean → `Stopped`; 3 bind / 4 locked / 5 unloadable →
  `Failed` immediately (restarting cannot help); 2 (usage: e.g. the default project directory
  exists but is not a project) during start → `Failed` immediately (verification fix: it used
  to crash-loop three times first); 70 (gave up after in-process restarts) and
  signals → restart policy. Safe mode on restart is the engine's own crash-loop decision (01
  §16.5); the user can force it with "Restart in safe mode".
* **Health** (`health.rs`): `GET http://127.0.0.1:<port>/api/v1/health`, 1 s timeout, ureq
  without TLS; `degraded` and `safe_mode` count as alive.
* **Which engine to attach to:** the live runtime files (valid schema, pid alive, `/health`
  ok); prefer the one whose `project` is the project the Studio was started with, else the
  lowest port.
* **Commands** (each granted explicitly): `engine_endpoint`, `engine_status`,
  `engine_restart{safeMode}`, `engine_stop`, `engine_logs_tail{lines}`,
  `engine_connect_remote{url}` (empty `url`: back to the local engine), `engine_pair{url, code,
  deviceName}`, `quit_decision{choice}` (`asking` / `cancel` / `keep_engine` / `stop_engine`),
  `menu_sync{state}`; `smoke_report{ok, detail}` only with the `smoke` feature.

### 4.5 Quit with the show running (07 §2.2)

1. Window close, Cmd/Ctrl+Q and menu Quit are intercepted (`CloseRequested` →
   `prevent_close`, `RunEvent::ExitRequested` → `prevent_exit`) and emitted as
   `app://quit-requested {spawnedByUs}`. A second request while one runs is ignored.
2. The Studio's `QuitDialog` knows `engine.status` (armed, playing):
   * spawned engine, nothing armed or playing → send `sys.shutdown`, answer `stop_engine`
     (spec: "With nothing armed the engine is stopped");
   * armed or playing, or the window is not in a session with the shell's engine (it cannot
     tell) → it answers `asking` at once, then shows the dialog: **"Quit Studio, keep show
     running"** (default, focused), "Stop engine and quit" (sends `sys.shutdown`, answers
     `stop_engine`), Cancel (Escape);
   * engine not spawned by this shell (install engine, attached, remote) → the Studio quits;
     the engine is never stopped by quitting (07 §2.2 rule).
3. `stop_engine`: the shell waits for the spawned child to exit (≤ 10 s), then terminates it
   (SIGTERM → clean shutdown with the clean marker; Windows `TerminateProcess` after the
   grace, autosave recovers), then exits. `keep_engine`: the shell exits; the detached engine
   keeps running and the next Studio attaches to it through the runtime file.
4. No answer and no `asking` within 5 s (hung page): a native dialog (tauri-plugin-dialog) with the same
   choices; "Stop engine" then terminates the spawned engine, since the page cannot send
   `sys.shutdown`.
5. System quits (macOS). Dock → Quit, the App Switcher, scripts (`quit app …`) and loginwindow
   send the `quit` Apple Event; AppKit's handler for it calls `terminate:`, which tao (no
   `applicationShouldTerminate:`) turns into an exit without `ExitRequested`: the flow above
   would be skipped and the spawned engine orphaned. `src-tauri/src/macos.rs` replaces that
   handler (`NSAppleEventManager`), suspends the event and calls `quit::system_quit`:
   * an ordinary quit runs steps 1–4 exactly like Cmd+Q; the sender's reply is sent when the
     app exits, or `userCanceledErr` (-128) when the user cancels;
   * logout / restart / shutdown (`keyAEQuitReason` = `logo` `rlgo` `rrst` `rest` `rsdn`
     `shut`): no dialog (the user may be gone, and nothing outlives the session: the OS ends
     the engine anyway), even over an open one: the spawned engine is terminated at once
     (SIGTERM, clean shutdown, bounded by the terminate grace), then the app exits and replies;
     an engine that is not ours is left alone. A session end never waits on the 5 s timeout or
     the user, and loginwindow sees the app quit as with `NSTerminateLater`.

   The flow's own exit (`AppHandle::exit`) stops the event loop without `terminate:`, so it is
   never intercepted again. An exit that bypasses the flow logs a warning (`RunEvent::Exit`
   without a decision). Windows and Linux have no separate system quit: the OS closes the
   window (`CloseRequested`) or ends the process.

### 4.6 Packaging the engine

`bundle.externalBin: ["binaries/lux-engine"]`: the bundler ships
`binaries/lux-engine-<target-triple>[.exe]` next to the app executable (signed with the app on
macOS). `tauri-build` checks the file exists **at every build** (also `cargo build`/`clippy`),
so `node scripts/stage-engine.mjs [--release] [--target T] [--no-build]` builds `lux-engine` in
the root workspace with the shared target dir and copies it there (`binaries/` is git-ignored).
At runtime `process::bundled_engine` resolves the engine next to `current_exe()`, or
`LUX_ENGINE_BIN` (dev and tests). Bundles: `.deb`/`.AppImage`/`.rpm` (Linux), `.app`/`.dmg`
(macOS), NSIS/MSI (Windows); updater, signing and notarization are later (M5 packaging).
Installable bundles, their install-and-launch verification in CI, releases and the optional
signing are in [`PACKAGING.md`](PACKAGING.md).

### 4.7 Front-end integration

* `src/shell/desktop/desktopHost.ts` — the `DesktopHost` interface (shell depends only on it).
* `src/platform/` — new module (07 §3.1 `platform/`), `MODULE_DEPS.platform = ['shell', 'net']`,
  `app` may import it; React/zustand/vanilla-extract banned there; the only importer of
  `@tauri-apps/api` (`2.13.0`, pinned with `@tauri-apps/cli 2.13.0`).
* `EngineSidecarChip` in the status bar (desktop only): glowing state chip, popover with pid,
  project, restart, safe mode, log tail; the failure screen reuses it.
* `menuBridge`: native menus emit registry command ids (`file.new`, `file.open`, `file.save`,
  `edit.undo`, `edit.redo`, `palette.open`, `output.blackout`, `output.panic`,
  `transport.toggle`, `help.shortcuts`, view mode switches, `engine.retry`, …); the Studio runs
  them through `CommandRegistry`, so menus and shortcuts share one implementation; `menu_sync`
  keeps enabled states in step (deduplicated). Studio items have no native accelerators (§8);
  only Quit has Cmd/Ctrl+Q.
* `desktopConnection`: the shell's engine is reached in `token` mode with a token store that
  reads the owner token from `engine_endpoint` on every attempt (a restart, even on the same
  port, is picked up by the ordinary reconnect; an attempt during a restart waits for it, up
  to 30 s). Any other address is a remote engine: device pairing, with `POST /api/v1/pair`
  sent by the shell (`engine_pair`) through a `fetch` adapter (`createEngineConnection`
  gained an additive `fetch` option), and the shell told (`engine_connect_remote`) so the
  chip shows "Remote".
* `desktopSession`: whenever the shell reports `attached`, the window connects to that
  endpoint; in smoke mode it reports to the shell once the session is live with a document,
  or when the engine failed.
* `DesktopEngineScreen` replaces the web connection screen until the first live session:
  starting / restarting / failed in plain words, Start / Start in safe mode / engine log, and
  "Connect to another engine…" (the ordinary connection panel).

### 4.8 Security configuration

* **CSP** (`tauri.conf.json`): `default-src 'self'; script-src 'self' 'wasm-unsafe-eval';
  style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:;
  worker-src 'self' blob:; connect-src 'self' ipc: http://ipc.localhost ws: wss:; object-src
  'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'` — the engine's Studio
  CSP minus `http(s):` in `connect-src` (pairing goes through the shell), plus the IPC
  endpoints. `dangerousDisableAssetCspModification: ["style-src"]` keeps `'unsafe-inline'`
  effective for React `style` attributes (engine-driven custom properties, 07 §7.4); Tauri
  would otherwise add nonces, which disable `'unsafe-inline'`. Scripts keep Tauri's hashes.
* **Headers:** COOP `same-origin`, COEP `require-corp`, CORP `same-origin`,
  `X-Content-Type-Options: nosniff`.
* **Capabilities:** one, `main`, for the `main` window only: `core:event:allow-listen` /
  `allow-unlisten` and the app's own command permissions. `build.rs` declares the commands with
  `AppManifest::commands`, which makes every app command **denied unless granted**. No
  filesystem, shell, HTTP, opener or global-tauri APIs; `withGlobalTauri: false`;
  `freezePrototype: true`; no remote URL gets IPC.
* `dragDropEnabled: false` so HTML5 drag and drop (palette → canvas) works in the webview.

### 4.9 Tests and CI

| Level | What | Where | Runs on |
|---|---|---|---|
| Unit | state machine (every transition, backoff, window), runtime file parse/validate (schema, stale pid, malformed, token redaction in `Debug`), args, log tail/prune, health parse | `sidecar/src/*` `#[cfg(test)]` | Linux, macOS, Windows |
| Integration (real engine) | spawn on a temp copy of `examples/first-light` with runtime/data/config dirs redirected → Attached; owner token opens a WebSocket session; SIGKILL / `TerminateProcess` → Restarting → Attached with a new pid; `sys.shutdown` → Stopped; attach to an engine started independently (`spawned_by_us: false`) and never restart it; stale runtime file ignored; a binary that exits 1 at once → CrashLoop → Failed; exit 4 (project locked) → Failed without retries | `sidecar/tests/real_engine.rs` (engine from `LUX_ENGINE_BIN` or the target dir; fails with instructions, never skips) | Linux, macOS, Windows |
| App unit | quit flow (every phase, including the `asking` acknowledgment), menu table (unique ids, every id is a literal in `builtins.ts` / a mode in `modes.ts`, enablement rules), event names and commands equal the TS mirror, IPC payload serde, remote URL validation | `src-tauri/src/*` `#[cfg(test)]` | all |
| Headless launch (real app, real engine) | `lux-studio` built with `--features smoke`, `LUX_STUDIO_SMOKE=1`, the staged engine, a throwaway home / data / config / runtime dir per scenario (`LUX_STUDIO_SMOKE_SCENARIO`): **spawn** (the shell spawns the engine, the Studio connects with the owner token and reports once the session is live and the document loaded; the app stops the engine and exits 0), **attach** (an engine started by the script first is attached through its runtime file as not-ours and survives the app), **restart** (the script `SIGKILL`s the engine after the first session; the shell restarts it and the Studio reports a live session on the new pid), **quit-keep** / **quit-stop** (the engine is spawned with `--arm`; the shell requests a quit, the Studio must acknowledge with `asking` (its dialog, not the native fallback); the check reads the dialog in the page — "Outputs are armed." — and clicks "Quit Studio, keep show running" / "Stop engine and quit"; the app exits 0 through the real quit flow and the script checks the engine is still running / gone). 90 s deadline in the app, 120 s per scenario in the script | `src-tauri/src/smoke.rs` (scenario logic unit-tested), `src-tauri/scripts/smoke.mjs` (`pnpm tauri:smoke`) | Linux (`xvfb-run`), macOS, Windows (runner desktops) |
| Studio unit | IPC narrowing of every Rust status shape, command arguments, error mapping (status / `PairError` / string), early unsubscribe; owner-token store (per-attempt token, waits for a restart); pairing through the shell; menu bridge (every native menu id is a registered command in the real registry, unknown ids warn once, deduplicated `menu_sync`); the desktop shell against the mock engine (start screen, connect with the owner token as `studio`, chip states and popover, restart / safe mode / log, failure screen, native menu commands, quit: nothing live stops without asking, armed asks with keep focused, cancel, stop sends `sys.shutdown`, engines not ours never stopped, smoke reports) | `src/platform/*.test.ts`, `src/shell/desktop/*.test.ts(x)` | all |
| Visual + axe | §4.10, with an in-page fake of the Tauri IPC (`__TAURI_INTERNALS__`) whose engine is the mock engine | `tests/visual/desktop.spec.ts` | Linux (pinned image) |

CI (`.github/workflows/ci.yml`, desktop-owned additions):

* `desktop (ubuntu-latest | macos-latest | windows-latest)`: the webkit packages and Xvfb on
  Linux; Rust 1.97.0; `pnpm install`; `pnpm -C apps/studio build`; `node
  apps/studio/src-tauri/scripts/stage-engine.mjs`; `cargo fmt --check`, `cargo clippy
  --workspace --all-targets --locked -- -D warnings` (with and without `--features smoke`),
  `cargo test --workspace --locked` (with and without `--features smoke`) in
  `apps/studio/src-tauri`; the five headless launch scenarios.
* `desktop-latest-stable` (non-blocking): clippy of the desktop workspace on the newest stable.

### 4.10 Goldens

The desktop shell itself has no new screen beyond Studio components; its Studio parts are
rendered in the web build for goldens (pinned container, `pnpm -C apps/studio e2e:docker:update`):

| Golden | Content |
|---|---|
| Starting | the desktop start screen while the shell spawns the engine (`desktop-starting.png`) |
| Status bar | the engine chip attached ("Engine: running") in the status bar (`desktop-statusbar.png`) |
| Chip popover | pid, project, address, Restart / Restart in safe mode / engine log well (`desktop-chip-popover.png`) |
| Failed | crash loop: reason, advice, Start / safe mode, the log well (`desktop-failed.png`) |
| Quit dialog | outputs armed, "Quit Studio, keep show running" focused (`desktop-quit-dialog.png`) |

---

## 5. File ownership

| Owner | Files |
|---|---|
| **editor** | `apps/studio/src/model/shader/**` (+ tests); `apps/studio/src/views/graph/shader/**` (+ tests, `shaderEditor.css.ts`); registration in `inspector/paramPanels.ts` and removal of `ShaderSourceField` in `inspector/NodeInspector.tsx` (B2 files, the seam they designed); palette template seam in `panels/NodePalette.tsx` (additive); `span` kept by `graphApi.ts` `parseDiagnostic` (additive, R2); "Open shader editor at error line" from `NodeDiagnosticBadge` (additive); syntax colour tokens in `src/design/tokens.ts` (additive, VD-10); mock engine `tests/mock-engine/mockShader.ts`, `shader.reflect` / `shader.status` / `shader.enable` dispatch in `MockEngine.ts`, `add_shader_node` and `set_shader_source.params` in `mockGraph.ts`; `tests/e2e/shader-editor.spec.ts`, `tests/real/shader-editor.spec.ts`, `tests/visual/shader-editor.spec.ts`; `/design` section for the editor theme and banner states; 07 / 02 spec text for §8.11 if it changes; editor rows in `apps/studio/README.md` |
| **desktop** | `apps/studio/src-tauri/**`; `apps/studio/src/platform/**`; `apps/studio/src/shell/desktop/**`; desktop wiring in `src/app/main.tsx` and `ShellServices.desktop` in `src/shell/services.tsx` (additive); status-bar mount of `EngineSidecarChip` and `QuitDialog` (additive in `StudioShell.tsx`); `tauri` scripts in `apps/studio/package.json`; `.github/workflows/ci.yml` desktop jobs; desktop sections of `docs/dev/RUNNING.md` and `apps/studio/README.md`; M1-INTEGRATION-VERIFICATION Tauri row update; `tests/visual/desktop.spec.ts` |
| done in this run (foundation) | S1–S3 (§2.2); `@codemirror/*`, `@lezer/highlight`, `@tauri-apps/api`, `@tauri-apps/cli` in `apps/studio/package.json` + lockfile; skeleton modules listed above with real types; `src-tauri` workspace (config, capability, icons, build script with the command allowlist, stage script); `MODULE_DEPS.platform` and lint/prettier ignores for `src-tauri/{gen,binaries,icons}`; `src-tauri/scripts` in `tsconfig.node.json` |

Shared files touched by this run (all additive): `apps/studio/package.json`, `pnpm-lock.yaml`,
`apps/studio/eslint.config.js`, `apps/studio/.prettierignore`, `apps/studio/tsconfig.node.json`,
`apps/studio/src/model/index.ts`, `apps/studio/src/model/graph/commands.ts`,
`apps/studio/src/shell/index.ts`, `apps/studio/src/gen/proto.ts` (generated), `crates/lux-api/src/{proto,schema,control,session}.rs`,
`crates/lux-engine/src/{graph_fixes,gpu_show,compile}.rs`, `crates/lux-engine/src/service/control.rs`,
`crates/lux-engine/tests/shader_api.rs`.

Order of work:

1. **editor:** `spans` → `directives` → `reflect` → `apply` → `status` → `persist` (unit tests
   each) → `wgslLanguage` + theme → `ShaderCodeEditor` → `shaderLint` → panel + banner +
   problems → register in `PARAM_PANELS` → templates + palette hits → mock engine → e2e → real
   e2e → goldens.
2. **desktop:** `runtime_file` → `machine` (exhaustive tests) → `process` / `health` / `logs` →
   `manager` → `real_engine.rs` → Tauri `lib.rs` / commands / menus / quit → `@/platform` +
   `shell/desktop` + `main.tsx` → smoke → CI jobs → docs.

The two meet nowhere in code: the editor runs identically in the desktop webview.

---

## 6. Tests

### Editor

* **Unit (vitest, jsdom, axe on components):** spans (table + property), directive scanner
  (every role, unknown kinds, legacy `@`), `ReflectScheduler` with fake timers (debounce, one in
  flight, stale drop, memo, flush, dispose, reconnect), `applyBlocker` matrix, `bannerFor` per
  state, memo parse (garbage, partial, old versions), `toCmDiagnostics` (severity mapping,
  spanless, out of range), tokenizer on WGSL samples (incl. nested comments and every prelude
  helper), completions by context, `ShaderEditorPanel` (read-only reasons, auto-apply toggle,
  apply → one `cmd.apply` with one `set_shader_source`, external change with / without
  draft), `ShaderBuildBanner` (each state, Enable / Retry GPU calls), `ShaderProblems`
  (keyboard, reveal), template hits.
* **e2e (mock engine):** create from the palette (each flavour), type an error → squiggle,
  gutter, hover, problems; fix → auto-apply → params rows change; Ctrl+Z on the canvas undoes
  the apply (one entry); suspect → Enable; CPU → Retry GPU; persistence across reload; keyboard
  only path; 10 000-line perf.
* **Real engine:** `tests/real/shader-editor.spec.ts` (either backend): the three templates
  reflect clean on the engine, a template creates the node in one undo step, an error is never
  sent, the fix auto-applies with a new `ty`, `shader.status` answers. `tests/real/shader-live.spec.ts`
  (GPU backend; lavapipe in CI, skipped without an adapter) — the B3 integration flow, §9.

### Desktop

See §4.9.

---

## 7. Visual goldens (pinned container only)

| Golden | Content |
|---|---|
| Shader inspector | Field template in the inspector: editor with highlighting (directives, keywords, prelude), reflected param rows below |
| Diagnostics | an error and a warning: squiggles, gutter glyphs, hover tooltip open, problems list |
| Build banners | `rejected_last_good`, `rejected_black`, `suspect` (Enable), `cpu_backend` (Retry GPU) |
| Palette | template hits with signatures and the ghost of a Pixel shader |
| Completions | `//! lux.param gain : ` type completions popup |
| Low-FX | the shader inspector in low-FX (VD-6) |
| Expanded editor | the large editor overlay (expand from the toolbar) |
| `/design` | editor theme swatches (syntax tokens with contrast labels), banner state matrix |
| Desktop (web-rendered) | engine chip states, quit dialog variants (§4.10) |

Each new screen passes the §7.9 checklist (no raw colours, three elevation levels, pressed
states sink, engine-driven glows, AA contrast and glyphs, reduced motion, low-FX parity).

---

## 8. Deviations

| Spec | Says | Decision | Why |
|---|---|---|---|
| 07 §8.11 | lint markers from `E0701` with `ShaderSpan{line,col}` | every severity and code with `{line, col, len}` | the engine reports W0703 / I0705 / E0706 / E0707 with spans too, and `len` gives exact ranges |
| 07 §8.11 | live recompile on pause-typing (600 ms) | reflect at 150 ms (diagnostics), apply at 600 ms only when the reflect is clean; per-node toggle | errors show sooner than the apply cadence; an invalid text is never sent (R1) |
| 07 §8.2 | — | templates are palette hits with reflected descriptors, not a separate dialog | ghost, signatures and wiring behave like any node |
| 07 §2.2 | spawn readiness: `/health ok within 10 s` | readiness = runtime file of the child's pid **and** `/health` | the token comes from the runtime file; the stdout announce goes to the log file (no pipe, so the engine can outlive the shell) |
| 07 §2.2 | — | `Stopped` state for a clean exit; attached (not ours) engines that vanish return to `Probing` | the spec's machine has no state for `sys.shutdown`; never restart an install engine |
| 07 §2.2 | backoff unspecified | 1 s, 2 s, 4 s; > 3 restarts in 120 s → `Failed` | spec limits, explicit delays |
| 07 §2.4 | `sharedArrayBuffer: desktop yes (Tauri headers)` | not on WebKitGTK (custom scheme is not cross-origin isolated, verified §4.2); the Studio does not need it | measured |
| 07 §2.3 | remote auth via `POST /api/v1/pair` from the page | through the shell (`engine_pair`) in the desktop build | the page origin is `tauri://localhost`; the engine sends no CORS headers, and `connect-src` stays free of `http(s):` |
| 07 §2.2 | the shell spawns `lux-engine` | spawns `lux-engine studio --sidecar --port 0 [--project P]` | `run` requires `--project`; `studio --sidecar` opens the default project like `studio`, serves the API without the web UI, never opens a browser and never prints the launch link (additive flag in `lux-engine`'s CLI) |
| 07 §2.2 | — | an attached engine this shell did not spawn that stops is re-probed for 10 s before the shell spawns its own | an install engine restarting (or a user restarting it) must not race a second engine for the project lock |
| 07 §2.2 | webview answers the quit request | the webview acknowledges with `asking` as soon as its dialog shows; only a page that neither answers nor acknowledges within 5 s gets the native dialog | the user may take longer than 5 s to read the dialog; a hung page still gets the native fallback |
| 07 §2.1 | native menus with accelerators | Studio items carry no native accelerators (only Quit has Cmd/Ctrl+Q); the Studio's own shortcut resolver handles keys | a native accelerator would fire twice (menu event + webview keydown) and steal keys from text fields (`Cmd+Z` in the shader editor) |
| M1c-B3 §4.9 | WebDriver smoke (`tauri-driver`) and `tauri build --debug --bundles` in CI | not added; the smoke scenarios drive the page from the shell instead (`WebviewWindow::eval` of a script that reads the quit dialog and clicks its button, reporting through the smoke-only `smoke_report`) | `tauri-driver` has no macOS driver, so a WebDriver suite would cover two of three OSes; the in-app driver runs the same five scenarios on all three. Bundling was not run here (disk), so it is not claimed |
| 07 §2.1 | `Updater`, `CrashReporter`, `DeepLinks`, multi-window | not in B3 | M1 exit criteria need spawn/attach/restart only; later milestones |

---

## 9. Integration (B3)

Both deliverables checked end to end against the real engine built from this tree
(`CARGO_TARGET_DIR` shared; `LUX_ENGINE_BIN` / `LUX_RECV_BIN` for the Playwright runs).

### 9.1 Shader editor on the real engine (`tests/real/shader-live.spec.ts`, CI `studio-real`)

On First Light's "Rainbow chase" track graph, with "Matrix sparkle" muted so the roofline and
the wire carry only the shader:

| Step | Checked on |
|---|---|
| Palette → "Image shader": `add_shader_node`, one history entry, the editor takes focus, "No problems" | `history.list`, page |
| Select all, type a source whose line 10 is `let shade = /* 🎨 ünïcödé */ undefined_level;` | page |
| The engine's reflect span is the UTF-16 column (`🎨` = 2 units, 4 UTF-8 bytes; the test asserts the byte column differs): the squiggle covers exactly `undefined_level`, one error gutter marker, the hover tooltip shows `E0701`, the problems list shows `10:<col>`; "✕ Has errors — not applied"; after the auto-apply pause the engine still holds the template | page, `doc.get` |
| The fix auto-applies (one more history entry); the reflected `Level` param appears as an inspector slider | `doc.get`, page |
| Wire the shader into the track output (Texture → Frame, the compiler's Project converter) | `doc.get` edges |
| The roofline is green and only green on the master pixel stream; armed, `lux-recv` decodes green-only frames | probe, `tools/lux-recv` |
| Inspector `Level` Home → 0: black on the stream and the wire; End → 1: green again | probe, `lux-recv` |
| Stage mode: the viewport shows green LEDs (WebGL2 preview of the same stream) | viewport screenshot |
| Apply `size(65536, 64)`: naga accepts it, the GPU rejects it (E0707 `max_texture_dimension_2d`): "Last good version running — the GPU rejected this version" with the driver message; `shader.status` = `rejected_last_good`; the roofline stays green on the stream and the wire | page, `shader.status`, probe, `lux-recv` |
| Engine Undo (history panel): the good source returns, the editor follows (no draft), the banner clears; Redo: rejected again, banner back; Undo | `doc.get`, page |
| Save: the graph file holds the node, `ty`, the source and `level: 1` | file |
| An unsaved apply, then Open project (keeping the last save when the autosave recovery dialog offers it): the saved source is back in the editor and lights the roofline | `doc.get`, page, probe |

Not automated on the real engine: GPU-suspect → Enable (needs a real device loss; the mock e2e
and unit tests cover the banner and `shader.enable`), and the CPU-backend banner (covered by
`shader-editor.spec.ts` when the engine has no adapter, and by the mock e2e).

### 9.2 Desktop app against the real engine

Automated (`scripts/smoke.mjs`, CI `desktop` on ubuntu / macOS / Windows; passed here under
Xvfb): **spawn**, **attach**, **restart** after `SIGKILL` (new pid, new port, new owner token;
the window reconnects by itself), **quit-keep** and **quit-stop** with the outputs armed through
the Studio's quit dialog (§4.9). The sidecar's real-engine integration tests run on all three
OSes too.

Found and fixed during integration: `stale_runtime_files_are_ignored` ended with `stop()` +
`shutdown()` without waiting, which left its engine running after the test (a detached
sidecar outlives the shell by design); it now waits with `stop_and_wait` and asserts the pid is
gone. In smoke mode the Studio now reports a live session once per attached engine (after the
previous session went down), which the restart scenario needs.

By hand (RUNNING.md §0 "The desktop app"): native menu items, the native quit dialog of a hung
page, single instance (needs a D-Bus session on Linux), window geometry restored on the next
launch, installers from `tauri:build`.
