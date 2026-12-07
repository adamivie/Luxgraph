# M1a verification (independent)

Wave M1a ("Engine backend + API") was checked by someone who did not write the code: the
gates were re-run, the binary was run by hand against `examples/first-light`, and the
wave's exit criteria and every M1a-mapped spec bullet were audited, along with a security
review of `lux-api` and an RT-safety review. Date: 2026-12-07, branch `claude/m1-studio`
(working tree on top of WIP snapshot `3ac6e12`).

Statuses: **PASS** = meets the criterion, with evidence. **PARTIAL** = works but a named
part is missing or untested. **FAIL** = not delivered.

## 1. Gates

| Gate | Result |
|---|---|
| `cargo fmt --all --check` | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean |
| `cargo test --workspace --no-fail-fast` | final run after the fixes: 608 passed, 0 failed, 1 ignored (pre-existing) |
| `cargo test --release -p lux-engine --test zero_alloc` | 5/5 green, including `serving_engine_with_api_client_and_pixels_stream_is_allocation_free` |
| `todo!` / `unimplemented!` / `FIXME` / `XXX` in `crates/` | none |
| `.unwrap()` / `.expect(` on non-test paths (lux-commands, lux-persist, lux-api, lux-engine, lux-output, lux-core `rt`) | none (the only hits were in a `#[cfg(all(test, unix))]` module) |

## 2. Hands-on run

The debug build was run on a copy of `examples/first-light`, with `lux-recv` listening for
Art-Net, sACN and DDP, and a Node 22 WebSocket client (`WebSocket` global) as the test
client.

| Step | Observed |
|---|---|
| `run --port 0 --sidecar --arm --play` | Sidecar line printed. Runtime file in `/tmp/luxgraph-user/` (no `XDG_RUNTIME_DIR`), dir `0700`, file `0600` |
| `lux-recv` | Frames kept arriving at about 40/s (the render rate) for the whole session, including across recompiles and after restart |
| `session.hello` with the owner token | role `admin`, rev 0, epoch 1 |
| `sub.add doc.patch`, `doc.snapshot`, `stream.open pixels rgb8` | Every pixels frame had magic `LXB1`, `payload_len + 32 == frame length`, and a keyframe first |
| `cmd.apply` set name, `add_prop` | rev 1 and 2. The `add_prop` recompiled to epoch 2 and the stream sent a keyframe on the epoch change |
| Repeated `(client, seq=2)` | Got the cached result (same rev and created id): dedupe works |
| `cmd.validate` on a bad path | `ok:false`, `no_such_path` at index 0 |
| `undo` / `redo` | `doc.patch` arrived with `PatchOrigin {client, kind, label, seq}`; undo/redo labels `Undo Add prop` / `Redo Add prop` |
| P1 over the wire | 13-step script (set, add_prop, batched set+rename, master intensity, remove_prop, undo/redo chains, `list_op` move). After each step the patched mirror matched a fresh `doc.snapshot` byte-for-byte (key-sorted) |
| `kill -9` and restart | `recovering its unsaved edits snapshot_rev=0 journal_lines=4`, W0832 takeover of the dead pid's lock. Name, the added prop and `dirty:true` were all recovered |
| `project.save` | `files_written: 10`; `project.json` and `stage/props.json` contained the edits |
| Second engine on the same project | exit code 4 |
| `ctl sys.shutdown` | Clean marker written and runtime file removed. The next start was not dirty, did no recovery and kept the edits |
| Wrong or missing token | `-32001 Unauthorized`, close code 4401 |
| A call before `hello` | No reply; the socket was closed |
| REST: `Host: evil.example` / `Origin: https://evil.example` | 403 / 403. WS upgrade with a bad Origin also returns 403 |
| REST: no token / token | 401 / 200. `/metrics` without a token returns 401; `/api/v1/health` is public |
| `--serve 0.0.0.0:0`, request with the LAN IP as Host | **Before the fix: 403 for every LAN client.** After: 200; host names still return 403 |
| `ctl` | `params.list`, `ctl.slots`, `telemetry.layout`, `stage.pixel_geometry`, `history.list`, `sys.status`, `engine.status` work. `graph.types` and `output.plan` return MethodNotFound (see §3) |

## 3. Audit: M1a exit criteria (docs/dev/M1-plan.md §3.1)

| # | Criterion | Status | Evidence / gap |
|---|---|---|---|
| 1 | Edit loop: hello → snapshot → cmd.apply (AddProp, Connect, SetParam, AddTrack, Set) → `doc.patch` with seq → undo → redo; P1 at every rev (proptest) | PASS | Hands-on P1 script (§2). `lux-api/tests/protocol.rs::hello_negotiates_and_commands_produce_patches`, `lux-engine/tests/api_e2e.rs`. P1 proptest is at processor level (`lux-commands/src/tests/props.rs`, 96 cases); the WS layer forwards those patches unchanged |
| 2 | Command invariants: apply∘inverse = identity, D1/D2/D3, failed batches leave the doc untouched, dedupe | PARTIAL | `undo_all_restores_redo_all_replays` and `merged_patches_equal_sequence`, plus the tour and scenario tests. Gap: the random generator has no AddProp/AddTrack/AddGraph/AddController/PatchRun (those are covered only by the deterministic tour); multi-client interleaving is scenario-tested only |
| 3 | Persistence: save→open byte-stable, P-C1, unchanged save writes 0 files, dir+zip, W0830, P-J, kill -9 recovery, M1 fixture migrates with 0 diff | PARTIAL | `lux-persist/tests/store.rs` (17), canon proptests, `api_e2e::kill_9_then_restart…`, hands-on kill -9. Gaps: kill -9 is exercised only during edits, not during a save or snapshot; the save→open proptest varies only metadata and settings; recovery of zipped projects is untested |
| 4 | Compile & swap: Compiler thread; latest-wins; value-only edits do not compile; carry-over; grace-pool revive; Graveyard; zero_alloc extended | PASS | `lux-engine/tests/compile_swap.rs` (7, including the 1000-edit storm with 0 RT allocations); `zero_alloc` serving test; the serving engine takes the compiler (`Engine::take_compiler`), so Control never compiles |
| 5 | Output hot-swap: only the changed device is recompiled; package installed before the swap; activates at its epoch; seq carried; old package returned via C30 to the Graveyard | PASS | `lux-output/tests/hot_swap.rs` (incremental == scratch proptest, sACN seq continuity, terminate/black for removed devices); `compile_swap::graveyard_drains_retired_output_packages` |
| 6 | Streams: pixels raw/lz4/delta_lz4, keyframes, values stream, golden header, fixtures | PASS | `fixtures/lxb1/*` (7 cases), `lux-api/tests/generated.rs::lxb1_fixtures_are_up_to_date`, `protocol.rs::pixel_and_values_streams`; hands-on keyframe on epoch change |
| 7 | Safety: stall policy, Render restart ≤ 3/60 s, crash-loop safe mode, boot.json, clean marker, lock, runtime file | PASS | `lux-engine/tests/supervisor.rs` (4), `lux-output/tests/stall_policy.rs` (6), `cli_tools.rs::crash_loop_boots_into_safe_mode…`; hands-on lock, clean marker and runtime file. Earlier report: `render_panic_is_restarted…` (< 2 s assertion) failed once under full-workspace load |
| 8 | Security: token on loopback, Origin/Host allowlists, non-loopback bind refused without auth, `safety.config` never granted to Agent/CoPilot, no cookie auth on REST | PASS (after fixes) | `protocol.rs::auth_and_origin_rejections`, `auth.rs` tests, hands-on 401/403. See §5 for the fixes |
| 9 | TS + schema: generated `proto.ts`/`compat.ts`/`curves.ts`, CI fails on drift; `GET /api/v1/schema` | PASS | `lux-api/tests/generated.rs::typescript_is_up_to_date`; `rest_routes` |
| 10 | CLI: run flags, `check`, `ctl`, `doctor`, `token`, `project check/fmt`, with tests | PASS | `lux-engine/tests/cli_tools.rs` (5); hands-on `ctl` |

## 4. Audit: M1a-mapped spec bullets (M1-plan §2)

| Item | Status | Evidence / gap |
|---|---|---|
| S1 WS JSON-RPC + binary streams | PASS | §2, protocol tests |
| S2 Compiler, Graveyard, Preview, API threads | PASS | `backend.rs`; RUNNING.md §7 thread table matches the running engine |
| S3 Incremental compile | PARTIAL | Latest-wins jobs and per-device output reuse. **Every graph instance is recompiled** on each structural compile (no per-graph program reuse), and there is no Worker fan-out (see 02-1/02-4) |
| S4 Commands + undo/redo | PASS | lux-commands tests, hands-on |
| S5 Canonical writer, migrations, assets | PASS | lux-persist tests |
| 01-1 lux-api; hello, versioning, resume | PASS | `protocol.rs::resume_replays_patches_and_streams`; -32013/4426 on major mismatch |
| 01-2 Owner token, Origin/Host, roles | PASS | §2, §5 |
| 01-3 `cmd.apply` / `cmd.validate` | PASS | hands-on |
| 01-4 `doc.snapshot/get/query` | PASS | hands-on; `doc.query` globbing is linear (no regex blow-up) |
| 01-5 `doc.patch` with `PatchOrigin.seq` | PASS | hands-on |
| 01-6 undo/redo/history.* | PARTIAL | Works. `history.jump` is done by repeated undo/redo |
| 01-7 Gestures + preemption | PARTIAL | Scenario tests pass. `gesture.preempted` carries gesture id 0 (the processor does not expose the preempted id) |
| 01-8 live.set/release/trigger/capture, output.*, panic | PARTIAL | live.set/release, output.*, panic work. Capture and crossfader live ops return MethodNotFound |
| 01-9 `pixels` stream incl. `force_keyframe` | PASS | protocol tests; hands-on. `max_kbps` is ignored; each stream encodes separately |
| 01-10 `node_tap` stream (CPU) | **FAIL** | Returns an error: the compiler has no tap support |
| 01-11 engine.status, diag, sys.status | PASS | hands-on |
| 01-12 project.* | PARTIAL | new/open/save/save_as/close/recover work (async on the persist worker). `list_recent` is not implemented; `recover` with `KeepBoth` behaves like `Recover` |
| 01-13 Asset upload (WS + REST) | PASS | `upload_over_websocket`, `rest_routes` (staging hardened, §5) |
| 01-14 `stage.layout` + LXPG | PARTIAL | Works. `topo`/`geom` preconditions are ignored (no 409); `bulb_m`/`color_rgb` are placeholders; `pos_local` repeats stage positions |
| 01-15 `telemetry.layout` | PARTIAL | Kernels carry empty node lists |
| 01-16 `graph.types` | **FAIL** | MethodNotFound ("not available in this engine build") |
| 01-17 specta TS, compat/curves, schema check, JSON Schema endpoint | PASS | `generated.rs` |
| 01-18 Command framework, coalescing, transactions | PASS | lux-commands scenarios (coalescing rules 1–4, txn abort including the interleaved case) |
| 01-19 Save, migrations, assets | PASS | lux-persist |
| 01-20 Compiler thread, incremental compile, `StageDirtyDetail` | PARTIAL | Compiler thread and latest-wins are done. `StageDirtyDetail` hints are not used by stage compile |
| 01-21 Value-only fast path | PASS | `value_only_dirt_never_schedules_a_compile`; hands-on `live.set` keeps the epoch |
| 01-22 State + slot carry-over | PASS | `apply_swap` carries slots by path hash; state per plan; compile_swap tests |
| 01-23 Graveyard + grace pool (C38) | PARTIAL | Works. C38 is a mutex shared by two non-RT threads instead of a snapshot channel (documented deviation) |
| 01-24 Swap-time `PixelRemapJob` gather (E14) | **FAIL** | Not implemented; `ShowSwap.migrations` is always empty. It depends on 03 `PixelRemap` (M1e) |
| 01-25 Readback (C8), `ctl.slots`, `values` stream | PASS | Render fills the readback triple buffer allocation-free; ≤ 30 Hz publisher; hands-on `ctl.slots` |
| 01-26 Autosave, journal, recovery, clean marker, lock | PARTIAL | Works for directory projects (hands-on, api_e2e). Undo history after recovery is approximate; plain `run` (not serving) has no autosave; zipped projects run without a lock in plain `run` |
| 01-27 Runtime file + `--sidecar` | PASS | hands-on; `cli_tools`. A dead engine's file is not removed (readers skip it) |
| 01-28 Supervisor: stall, Render restart, stall policy, safe mode | PASS | supervisor/stall_policy tests. A hung Output thread leads to an in-process restart, not an in-place restart |
| 01-29 OS RT APIs (macOS/Windows/rtkit) | PARTIAL | Implemented. macOS/Windows only cross-compiled and clippy-checked; rtkit unit-tested at the message level; not run on real hosts |
| 01-30 REST basics | PARTIAL | health/status/commands/params list+PUT/output/metrics are there. `GET /params/{path}` is missing |
| 01-31 check/ctl/doctor/token | PASS | `cli_tools.rs`. Tokens are stored in `tokens.json`, not `tokens.toml`; no `last_used`/`allow_ips` |
| 01-32 Clippy RT lints | PARTIAL | Per-crate `clippy.toml` in lux-render/mixer/color/output. No `#![deny(...)]` at the crate roots, and no coverage for the RT modules inside lux-engine (`render.rs`, `output_thread.rs`) |
| 01-33 Output incremental plan + hot-swap, C30 | PASS | hot_swap tests |
| 02-1 Per-graph generation coalescing + Worker fan-out | **FAIL** | Coalescing is per job only; graph compile is sequential on the Compiler thread |
| 02-2 GraphCommand handlers + `SetDocValue` | PASS | lux-commands graph handlers; `RegistryCatalog` value path |
| 02-3 Live writes from the network API | PASS | hands-on `live.set` |
| 02-4 Reuse of unchanged graph programs | **FAIL** | Not implemented (see S3) |
| 02-5 Graveyard state grace pool | PASS | `grace_pool_revives_state_of_an_undone_removal` |
| 02-6 Preview taps (CPU) | PARTIAL | The master tap feeds `pixels`; node taps are missing (01-10) |
| 03-1 StageCommand handlers for M0 entities | PASS | tour and proptests (remove_prop/controller, set) |
| 03-2 Saving `stage/` through 06 | PASS | hands-on save writes `stage/props.json` |
| 03-3 Stage compile on the Compiler thread with Worker fan-out | PARTIAL | Runs on the Compiler thread; no fan-out |
| 04-1 `devices` topic with counters | **FAIL** | `Topic::Devices` exists in `proto.rs` but nothing publishes it; per-device `DeviceHealth` is available via `OutputRtPackage::health()` |
| 04-2 `output.plan` read API | **FAIL** | MethodNotFound |
| 04-6 Incremental per-device compile + hot-swap + C30 | PASS | as 01-33 |
| 04-8 Dim LUT + stall fader | PASS | `stall_policy.rs` |
| 05-1 MixerCommands for M0 entities | PASS | lux-commands |
| 05-2 Mixer serialization round-trip | PASS | lux-persist round trips |
| 05-3 Compiler-thread `MixerProgram` compile | PASS | on the Compiler thread (full recompile per job) |
| 06-1 canon writer | PASS | canon proptests |
| 06-2 Migration framework, kinds at 1.0.0, M1 fixture | PARTIAL | Framework and proptests are done; first-light upgrade test. No separate "M1 fixture project" committed |
| 06-3 ProjectStore | PASS | `store.rs` tests (zip save-as hardened, §5) |
| 06-4 AssetStore + index | PASS | asset tests |
| 06-5 Autosave, journal, recovery, untitled | PASS | recovery tests; hands-on |
| 06-6 ProjectCommand, AssetCommand | PASS | lux-commands |
| 06-7 `.gitignore` / `.gitattributes` | PASS | layout golden tests |
| 06-8 `Blank` template | PASS | template test |
| 06-9 `project check` / `fmt` | PASS | `cli_tools::check_and_project_tools_exit_codes` |

## 5. Security review of `lux-api` (and the paths it reaches)

| Area | Finding | Action |
|---|---|---|
| Tokens | 32 random bytes, base64url; stored as salted SHA-256; constant-time compare (`subtle`); expiry checked; owner token only in the `0600` runtime file | OK |
| Auth on WS | `hello` within 5 s or close; per-IP lockout (10 failures / 10 min); `auth.mode = none` refused off loopback; the engine never uses `none` | OK |
| Auth on REST | Bearer only, no cookies; `/metrics` private by default | OK. Minor: the per-IP lockout is not applied on REST (brute-forcing a 256-bit token is not feasible) |
| Host / Origin | Host must be loopback, the bind IP or an allowlisted name (DNS rebinding); Origin must be the Tauri/localhost defaults or allowlisted; a missing Origin is allowed (non-browser) | **Fixed bug:** with `--serve 0.0.0.0:PORT` the bind IP is `0.0.0.0`, so every LAN client (Host = the machine's LAN IP) got 403, making the documented LAN mode unusable. IP-literal Hosts are now accepted when bound to an unspecified address; host names still need the allowlist (`auth.rs`, test added). Note: the engine CLI has no flag for `allowed_hosts` / `allowed_origins`, so a LAN browser origin cannot be allowed yet |
| Runtime discovery dir | Without `XDG_RUNTIME_DIR` it falls back to `/tmp/luxgraph-$USER`; `DirBuilder::recursive` accepted a pre-existing directory owned by anyone. Another local user could pre-create it, then swap the runtime file or plant symlinks for the `.tmp` file | **Fixed:** `create_private_dir` now requires a real directory (not a symlink) owned by the effective uid and clears group/other bits (`discovery.rs`, test added) |
| Upload staging | Default staging dir was the shared `/tmp/luxgraph-uploads`, created with default permissions; files opened with `File::create` (follows symlinks) under predictable names (`pid`, client id, counter). A local attacker could redirect writes to arbitrary files or swap a staged file between hash check and import | **Fixed:** default is `<runtime_dir>/uploads` (private, ownership-checked), and files are opened with `create_new` (O_EXCL) on both WS and REST paths (`server.rs`, `session.rs`, `rest.rs`) |
| Path traversal (project files / assets) | `fsutil::join_rel` pushed `..` segments. Asset `ext` is client-controlled (`asset.register` / `Set /assets/{id}/ext`) and reaches `blob_path` → `join_rel`, so an Editor could make verify/save-as read (and copy into a project) any file the engine can read. Snapshot listings from a shared project also flow through `join_rel` | **Fixed:** `join_rel` keeps only plain `Normal` components (drops `..`, `.`, roots, drive prefixes) (`fsutil.rs`, test added). External assets keep a plain join (by design they can live outside the project, M3) |
| Save-as clobbering | `project.save_as {format: zip}` overwrote any existing regular file (e.g. a dotfile) with a zip. The directory branch already refused non-project targets | **Fixed:** zip save-as refuses an existing file that is not a LuxGraph zip project (`store.rs`, test added in `tests/store.rs`) |
| Project paths | `project.open/new/save_as` take arbitrary absolute paths. This is by design for `project.open` (Admin) and `project.save` (Editor) | Residual risk, documented: an Editor token can create project trees anywhere the engine user can write (no clobbering after the fix above). Consider restricting save_as to Admin or to configured roots for LAN tokens |
| Message sizes | WS text/binary ≤ 16 MiB (`max_text`); REST JSON bodies use the axum default 2 MiB; asset upload streamed with a 4 GiB cap and ≤ 4 concurrent uploads per session | OK (authenticated disk use bounded only by the 4 GiB per-file cap) |
| Backpressure / DoS | Per-client outbox: reliable queue 8 MiB / 10k, then `doc.reset{lag}`; latest-wins and lossy classes; stream frames round-robin; C5 `try_send` → `Busy`; token buckets (cmd 500/s, live 2000/s); max 32 clients, 64 subs, 16 streams; resume ring 2000 patches / 16 MiB | OK |
| Discovery / ctl | `ctl` skips dead-pid runtime files | OK |

## 6. RT-safety review (code now touching Render / Output)

| Code | Finding |
|---|---|
| `render.rs::publish_master_preview` | Bounded copy into a preallocated triple-buffer slot; `taps.wants` is atomic. OK |
| `render.rs` readback fill (`Readback::fill`) | Fills preallocated arrays, ignores slots beyond capacity (taps are resized at swap). OK |
| `render.rs::apply_swap` | `mem::swap`/`take` of preallocated parts; old show/swap retired through the ring to the Graveyard; `Arc::clone` only. OK |
| `lux-output` `take_over` / activation | Allocation-free carry of seq, latch and health; terminate packets sent from preallocated templates. OK |
| `lux-output` `OutputCmd::ReplaceBus` | **Fixed:** it did `Box::new(old)` on the Output thread (an allocation during a Render-hang recovery). It now swaps through the incoming box, so the old reader goes back in the same allocation with no allocation or free on Output (`scheduler_fx.rs`) |
| Parked returns overflow | Leaks (with `rt_log!`) rather than dropping on Output; documented policy. OK |
| Graveyard | Retired packages, swaps, shows and encoded buffers are dropped on `lux-graveyard`; ring overflow is counted (`leaked_retirements`). OK |
| Clippy RT lints | Only per-crate `clippy.toml` lists; lux-engine's RT modules are covered by the `zero_alloc` runtime guard only (see 01-32) |
| `zero_alloc` (release) | 5/5 green including the serving engine with a live API client and pixels stream |

## 7. Fixes made in this verification

1. `crates/lux-api/src/auth.rs`: LAN Host fix for unspecified binds (+ test).
2. `crates/lux-api/src/discovery.rs`: `create_private_dir` ownership/symlink/permission checks, now `pub(crate)` (+ test).
3. `crates/lux-api/src/server.rs`, `session.rs`, `rest.rs`: private upload staging dir, `create_new` staging files.
4. `crates/lux-persist/src/fsutil.rs`: `join_rel` contained to the root (+ test); `asset.rs`: External assets use a plain join.
5. `crates/lux-persist/src/store.rs`: zip save-as refuses non-project files (+ test in `tests/store.rs`).
6. `crates/lux-output/src/scheduler_fx.rs`: allocation-free `ReplaceBus`.

Final gate run after the fixes: fmt clean, workspace clippy `-D warnings` clean, workspace
tests 608 passed / 0 failed / 1 ignored, release `zero_alloc` 5/5.

## 8. Open items for the next pass

FAILs, in suggested priority order:
1. `devices` topic.
2. `output.plan`.
3. `graph.types` over the M0 registry.
4. `node_tap` streams.
5. Per-graph program reuse with Worker fan-out (02-1/02-4, S3).
6. `PixelRemapJob` (01-24, which needs M1e `PixelRemap`).

Smaller gaps:
- `GET /params/{path}`.
- `project.list_recent`.
- An engine CLI/config for `allowed_hosts` / `allowed_origins`.
- REST auth lockout.
- Stale runtime-file cleanup.
- A duplicated phrase in the "project is locked" error message.
- A proptest generator covering add-type commands.
- kill -9 during save/snapshot.
- Zipped-project recovery tests.
