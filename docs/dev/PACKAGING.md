# Packaging LuxGraph Studio (desktop installers)

LuxGraph Studio ships as native installers for Linux, macOS and Windows. Each package holds
the desktop shell (`lux-studio`, Tauri 2, `apps/studio/src-tauri`), the Studio web build it
embeds, and the `lux-engine` binary as a **sidecar**, which the shell starts for you (see
[RUNNING.md](RUNNING.md), "The desktop app"). This page covers how the packages are built,
how they are verified, how to cut a release and how signing works.

| OS | Packages | Built on | Notes |
|---|---|---|---|
| Linux x86_64 | `.deb`, `.rpm`, `.AppImage` | Ubuntu 22.04 | needs WebKitGTK 4.1 (the .deb / .rpm declare it; the AppImage bundles it) |
| macOS | universal `.dmg` (with the `.app`) | macOS 15 (Apple silicon) | one bundle for Apple silicon and Intel; macOS 10.15+ |
| Windows x86_64 | NSIS `-setup.exe` (per user), `.msi` (per machine) | Windows Server 2022 | WebView2 is installed by the installer when missing |

Release asset names: `LuxGraph-Studio_<version>_amd64.deb`, `LuxGraph-Studio-<version>-1.x86_64.rpm`,
`LuxGraph-Studio_<version>_amd64.AppImage`, `LuxGraph-Studio_<version>_universal.dmg`,
`LuxGraph-Studio_<version>_x64-setup.exe`, `LuxGraph-Studio_<version>_x64_en-US.msi`, and
`SHA256SUMS.txt`. The Debian package is called `lux-graph-studio` (the bundler derives it from
the product name); it installs `/usr/bin/lux-studio`, `/usr/bin/lux-engine` and a desktop entry.

## 1. How the sidecar is bundled and found

`tauri.conf.json` lists `bundle.externalBin: ["binaries/lux-engine"]`. At build time the
bundler expects `apps/studio/src-tauri/binaries/lux-engine-<target-triple>[.exe]` and copies it,
renamed to `lux-engine[.exe]`, **next to the shell executable** in every package:

| Package | Shell | Engine |
|---|---|---|
| .deb / .rpm | `/usr/bin/lux-studio` | `/usr/bin/lux-engine` |
| AppImage | `<mount>/usr/bin/lux-studio` | `<mount>/usr/bin/lux-engine` |
| macOS | `LuxGraph Studio.app/Contents/MacOS/lux-studio` | `LuxGraph Studio.app/Contents/MacOS/lux-engine` |
| Windows | `<install dir>\lux-studio.exe` | `<install dir>\lux-engine.exe` |

At run time the shell resolves the engine as `current_exe().parent()/lux-engine[.exe]`
(`lux_sidecar::process::bundled_engine`), unless `LUX_ENGINE_BIN` is set (development and
tests set it to `target/debug/lux-engine`; an installed app never needs it). The package
checks (§3) start the installed app without `LUX_ENGINE_BIN` and verify that the engine
process it started is exactly this bundled file.

`apps/studio/src-tauri/scripts/stage-engine.mjs` builds and stages the engine:

```sh
node apps/studio/src-tauri/scripts/stage-engine.mjs                     # debug, host triple (dev)
node apps/studio/src-tauri/scripts/stage-engine.mjs --release           # release, host triple
node apps/studio/src-tauri/scripts/stage-engine.mjs --release --target x86_64-pc-windows-msvc
node apps/studio/src-tauri/scripts/stage-engine.mjs --release --target universal-apple-darwin
```

- `--target T` builds with `cargo build --target T` and stages `lux-engine-T`.
- `--target universal-apple-darwin` (macOS only) builds `aarch64-apple-darwin` and
  `x86_64-apple-darwin`, stages both (tauri-build checks the per-arch file while the CLI
  compiles each slice of the shell) and stages their `lipo -create` union as
  `lux-engine-universal-apple-darwin`, which goes into the universal `.app`.
- Windows `--release` links the C runtime statically (`+crt-static`, via
  `CARGO_TARGET_<TRIPLE>_RUSTFLAGS` with an explicit target, so `target/release` and the dev
  builds are untouched), as tauri-build does for the shell: the installed app runs without the
  Visual C++ Redistributable. The package check fails if either executable imports
  `vcruntime*.dll` / `msvcp*.dll`.
- Linux `--release` strips the staged copy's debug info (the engine's release profile keeps
  line tables: ~150 MB → ~37 MB); symbols stay, so panic backtraces still name functions.

Staged binaries are never committed (`binaries/.gitignore`).

## 2. Building packages locally

Prerequisites: the pinned Rust toolchain (`rust-toolchain.toml`), Node 22 + pnpm
(`pnpm install`), and per OS:

- **Linux:** `sudo apt-get install libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev
  libsoup-3.0-dev libjavascriptcoregtk-4.1-dev patchelf file`. The AppImage step downloads
  linuxdeploy from GitHub. For the checks: `xvfb xdotool rpm rpm2cpio cpio` (and docker for
  `distro-check.sh`).
- **macOS:** Xcode command line tools; for universal builds
  `rustup target add aarch64-apple-darwin x86_64-apple-darwin`.
- **Windows:** the MSVC build tools; WebView2 (preinstalled on Windows 10/11). The bundler
  downloads NSIS and WiX itself.

```sh
export CARGO_TARGET_DIR=$PWD/target          # the shared target dir, as for every build
pnpm -C apps/studio tauri:build              # release engine + all bundles of this OS (host triple)
pnpm -C apps/studio tauri:bundle-check       # install/extract each bundle and launch-check it
```

`tauri:build` is `stage-engine.mjs --release && tauri build`; the bundles land in
`target/release/bundle/<format>/`. To build what CI builds, name the target and formats:

```sh
node apps/studio/src-tauri/scripts/stage-engine.mjs --release --target universal-apple-darwin
pnpm -C apps/studio tauri build --target universal-apple-darwin --bundles app,dmg
node apps/studio/src-tauri/scripts/bundle-check.mjs --target universal-apple-darwin
```

(Output then goes to `target/<triple>/release/bundle/`.) `tauri build` runs `pnpm build`
first (`build.beforeBuildCommand`), so the embedded Studio build is always fresh. A named
`--target` builds into its own `target/<triple>/` tree, so it does not reuse the host build.

## 3. Verification

`apps/studio/src-tauri/scripts/bundle-check.mjs [--target T] [--install] [--require-quit]
[--expect-signed] [--expect-notarized] [format …]` checks every bundle of this OS (Linux
`deb rpm appimage`, macOS `app dmg`, Windows `nsis msi`). For each format it:

1. checks the package metadata: version, files, dependencies (`dpkg-deb -f/-c`, `rpm -K/-qp`,
   Info.plist, `codesign --verify --deep --strict`, `lipo -archs` of both executables — both
   slices for universal — and the merged `NSLocalNetworkUsageDescription`);
2. installs or extracts it as a user's machine would: `apt-get install ./….deb` with
   `--install` (else `dpkg-deb -x`), the .rpm unpacked with rpm2archive / rpm2cpio, the
   AppImage `--appimage-extract`ed and run through its `AppRun`, the dmg attached and the .app
   copied out of it, the NSIS installer run silently into a scratch dir (`/S /D=…`), the MSI
   installed per machine with `--install` (else unpacked as an administrative image). The
   MSI's install directory is taken from its verbose log (`INSTALLDIR`) and must be where
   Tauri's WiX template puts it: `%ProgramFiles%\<productName>`, unless
   `HKCU\Software\<publisher>\<productName>` holds a previous install's location (its
   `InstallDir`, else the NSIS installer's default value), which the template reuses. NSIS's
   silent uninstall keeps that value, so the check removes the key again when it created it
   (otherwise the MSI would follow it into the deleted NSIS directory); the log tail is printed
   when the install or uninstall fails;
3. checks the installed layout: app and sidecar side by side, `lux-engine --version` prints
   the release version, no Visual C++ runtime imports (Windows), Authenticode / Developer ID
   signatures with `--expect-signed`, Gatekeeper and the stapled ticket with
   `--expect-notarized`;
4. runs the package launch check against the **installed** app (below);
5. uninstalls (apt remove, the NSIS uninstaller, `msiexec /x`) and checks the files are gone.

**Package launch check** (`smoke.mjs --package --app <installed app> --engine <bundled
engine> [--require-quit]`). The installed release app has no `smoke` feature, so it is
observed from outside, in a throwaway home/data/runtime directory and without
`LUX_ENGINE_BIN`:

- the app starts and spawns an engine; the engine's runtime file appears and the running
  engine's executable is the bundled sidecar (`/proc/<pid>/exe`, `ps`, `Get-Process`);
- the engine serves `/api/v1/status` with the owner token from its runtime file;
- the Studio page, loaded from the assets embedded in the app, connects: the engine's
  `lux_api_clients` gauge (`GET /metrics`) counts its WebSocket, and it stays connected and
  the app stays up for 5 s;
- a real quit request — Ctrl+Q via XTEST under Xvfb (Linux; the script starts its own Xvfb
  without a display), `CloseMainWindow` (WM_CLOSE to the main window, Windows), the Apple Event
  `quit` (macOS) — makes the app stop its engine (nothing is live) and exit 0, leaving no
  runtime file and no WebKit processes. On macOS the event goes through the app's own `quit`
  handler (M1c-B3 §4.5 step 5), which answers it when the app exits, so `osascript` returning
  successfully is part of the check. With `--require-quit` a quit that cannot be delivered or
  is not acted on within 30 s fails the check; without it the app and engine are terminated
  and the run prints a warning (CI requires it on every OS).

The full scenario set (attach, restart after a kill, quit with the show running) stays with
the debug `smoke` build (`smoke.mjs` without `--package`, CI job `desktop`); the package check
proves that the *package* runs: bundled assets, bundled sidecar, real install location.

**Clean distributions** (`scripts/distro-check.sh <image> <package>`, Linux, docker): installs
the .deb on `ubuntu:22.04`, `ubuntu:24.04`, `debian:12` and the .rpm on `fedora:44` with the
distribution's package manager, then requires every shared library of both executables to
resolve (`ldd`) and `lux-engine --version` to run. This is what catches a glibc newer than a
target distribution has: the bundler does not declare a libc version, so the packages are
built on the oldest supported Ubuntu (22.04, glibc 2.35).

Locally verified on Linux: all three formats pass bundle-check (installed .deb, extracted
.rpm, AppImage), the deb on ubuntu:24.04 and the rpm on fedora:41/44; a 24.04-built deb fails
on debian:12 (glibc 2.39), as expected and as the check reports.

## 4. CI: `.github/workflows/release.yml` ("Desktop bundles")

| Trigger | What runs |
|---|---|
| tag `v*` | version check against the tag, all bundles, verification, upload, **draft release** |
| manual (`workflow_dispatch`) | all bundles, verification, upload (no release) |
| push to `main` | the same as manual: every merge is packaged and launch-checked |
| pull request touching packaging | the same, for PRs that change `tauri.conf.json`, the desktop `Cargo.toml`/`Cargo.lock`, `build.rs`, `Info.plist`, icons, capabilities, `src-tauri/scripts/**`, `sidecar/src/process.rs`, `apps/studio/package.json`, the root `Cargo.toml`, `rust-toolchain.toml` or the workflow |

Other PRs keep only `ci.yml`, whose `desktop` job builds, tests and smoke-tests the debug app
on all three OSes. Jobs:

- **version** — `scripts/version.mjs check [--tag $GITHUB_REF_NAME]`.
- **bundle** (matrix `linux-x86_64` / `macos-universal` / `windows-x86_64`) — stage the release
  engine for the target, `tauri build --ci --target <triple> --bundles <formats>`,
  `bundle-check.mjs --install --require-quit` (`--expect-signed` /
  `--expect-notarized` when the secrets are present), `distro-check.sh` (Linux), then upload
  the installers as the artifact `bundles-<name>` (14 days).
- **release** (tags only) — downloads every artifact, writes `SHA256SUMS.txt`, and creates a
  **draft** release with generated notes (`gh release create --draft --verify-tag`;
  pre-release when the version has a `-N` suffix). Re-running a tag replaces the assets of
  the existing release.

Runner images are pinned (`ubuntu-22.04`: glibc floor; `macos-15`; `windows-2022`: the
MSI's WiX ICE validation needs VBScript, not installed on `windows-2025`). macOS is the
slowest leg: it compiles the engine and the shell twice (one slice per architecture).

## 5. Versions and cutting a release

**One source of truth:** `[workspace.package] version` in `apps/studio/src-tauri/Cargo.toml`.
`tauri.conf.json` has no `version`, so the Tauri CLI uses the shell crate's version for every
bundle (file names, Info.plist, .deb/.rpm metadata, installer versions). The other places
that state a version must match it, and `apps/studio/src-tauri/scripts/version.mjs` checks
or rewrites them together:

- `apps/studio/src-tauri/Cargo.toml` `[workspace.package] version` (lux-studio, lux-sidecar)
- `Cargo.toml` `[workspace.package] version` (lux-engine, so `lux-engine --version` matches)
- `apps/studio/package.json` `version`
- the workspace members' entries in `Cargo.lock` and `apps/studio/src-tauri/Cargo.lock`
  (CI builds with `--locked`)

`tests/node/packaging.test.ts` runs the same check in the ordinary `studio` CI job.

Versions are `X.Y.Z`, or `X.Y.Z-N` with a numeric pre-release `N` ≤ 65535 for release
candidates: the Windows MSI accepts nothing else (no `-rc.1`).

To cut a release:

```sh
git switch -c release/v0.2.0 origin/main
node apps/studio/src-tauri/scripts/version.mjs set 0.2.0   # every file above, lockfiles included
node apps/studio/src-tauri/scripts/version.mjs check       # prints 0.2.0
git commit -am "Release 0.2.0"                              # PR, review, merge to main
git switch main && git pull
git tag -a v0.2.0 -m "LuxGraph Studio 0.2.0"                # on the merged commit
git push origin v0.2.0
```

The tag runs "Desktop bundles"; its `version` job fails if the tag is not `v<version>`. When it
is green, open the draft release on GitHub, edit the notes, check the assets (and
`SHA256SUMS.txt`) and publish it. A failed tag build can be re-run from the Actions page; to
fix the code, delete the tag (`git push --delete origin v0.2.0`, and the draft), merge the
fix and tag again.

## 6. Signing and notarization (optional)

Without secrets every run succeeds and produces **unsigned** packages: macOS bundles are
ad-hoc signed (`bundle.macOS.signingIdentity: "-"`, required for Apple silicon), so a
downloaded dmg is quarantined by Gatekeeper and users must allow it (right-click ▸ Open, or
`xattr -dr com.apple.quarantine "/Applications/LuxGraph Studio.app"`); Windows shows a
SmartScreen warning. Configure these repository secrets (Settings ▸ Secrets and variables ▸
Actions) to sign:

| Secret | Use |
|---|---|
| `APPLE_CERTIFICATE` | base64 of the "Developer ID Application" certificate exported as .p12 |
| `APPLE_CERTIFICATE_PASSWORD` | the .p12 password |
| `APPLE_SIGNING_IDENTITY` | e.g. `Developer ID Application: Example Ltd (TEAMID1234)` |
| `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID` | notarization: Apple ID, an app-specific password, team id |
| `WINDOWS_CERTIFICATE` | base64 of the code-signing certificate as .pfx |
| `WINDOWS_CERTIFICATE_PASSWORD` | the .pfx password |

Optional repository variable `WINDOWS_TIMESTAMP_URL` (default
`http://timestamp.digicert.com`).

- **macOS:** with `APPLE_CERTIFICATE` and `APPLE_SIGNING_IDENTITY` the Tauri bundler imports
  the certificate into a temporary keychain and signs inside out (the sidecar first, then the
  app) with the hardened runtime; with the three notarization secrets as well it submits to
  Apple's notary service and staples the ticket, and the check then runs `spctl` and
  `stapler validate`. Empty secrets are unset before the build (the bundler treats a set but
  empty variable as configured).
- **Windows:** the workflow imports the .pfx into the runner's user store and passes its
  thumbprint (`bundle.windows.certificateThumbprint`, SHA-256, timestamped) through
  `tauri build --config`; the bundler signs the executables and both installers, and the
  check requires a valid Authenticode signature on the installers and the installed
  executables. An EV certificate on a hardware token or a cloud HSM needs
  `bundle.windows.signCommand` instead (not wired up).
- **Updater:** not used. `TAURI_SIGNING_PRIVATE_KEY` only matters for
  `bundle.createUpdaterArtifacts` with the updater plugin; adding auto-update means adding
  the plugin, an update endpoint and that key.

## 7. Per-OS notes

- **Linux.** The .deb/.rpm depend on the distribution's WebKitGTK 4.1 and GTK 3 (Ubuntu 22.04+,
  Debian 12+, Fedora with `webkit2gtk4.1`). The AppImage carries its libraries; on a
  system without FUSE 2 run it with `--appimage-extract-and-run`. The shell's single-instance check uses the
  D-Bus session bus (absent in containers and under bare Xvfb: it then launches normally).
  Only x86_64 is built; arm64 needs an arm64 runner (cross-building WebKitGTK apps is not
  supported by the bundler).
- **macOS.** One universal bundle, minimum macOS 10.15. `src-tauri/Info.plist` is merged into
  the bundle's Info.plist: `NSLocalNetworkUsageDescription` explains the local network prompt
  (macOS 15+) the engine triggers when it sends to LED controllers. The dmg is built with
  `--skip-jenkins` on CI (no Finder window layout).
- **Windows.** NSIS installs per user into `%LOCALAPPDATA%\LuxGraph Studio` (no admin), the
  MSI per machine into `C:\Program Files\LuxGraph Studio`. Both install WebView2 when it is
  missing (bootstrapper download). The engine runs without a console window
  (`DETACHED_PROCESS | CREATE_NO_WINDOW`). Only x64 is built.
