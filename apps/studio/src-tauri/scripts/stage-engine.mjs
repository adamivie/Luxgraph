#!/usr/bin/env node
// Stages the lux-engine sidecar for the Tauri bundler (`bundle.externalBin`), which expects
// `binaries/lux-engine-<target-triple>[.exe]` next to tauri.conf.json at build time
// (tauri-build checks for it even for `cargo build`). See docs/dev/M1c-B3.md §4.6 and
// docs/dev/PACKAGING.md.
//
//   node scripts/stage-engine.mjs [--release] [--target <triple>] [--no-build]
//
// Builds `lux-engine` in the repo's root (engine) workspace with the shared target dir
// (CARGO_TARGET_DIR, else <repo>/target), then copies it. Without `--target` the host triple
// is staged from the host build (`target/<profile>/`); with `--target T` the engine is built
// with `cargo build --target T` (`target/T/<profile>/`) and staged as `lux-engine-T`.
//
// `--target universal-apple-darwin` (the macOS universal bundle, `tauri build --target
// universal-apple-darwin`) builds both `aarch64-apple-darwin` and `x86_64-apple-darwin`,
// stages each of them (tauri-build checks the per-arch file while the CLI compiles each
// slice of the shell) and stages their `lipo -create` union as
// `lux-engine-universal-apple-darwin`, the file the bundler copies into the .app.
//
// Windows (MSVC) `--release`: the engine is built with the C runtime linked statically
// (`+crt-static`, as tauri-build does for the shell), so the installed app runs on a machine
// without the Visual C++ Redistributable. The flag goes through
// `CARGO_TARGET_<TRIPLE>_RUSTFLAGS` with an explicit `--target`, which keeps build scripts and
// the dynamically linked dev builds in `target/debug` / `target/release` untouched; the
// static build lives in `target/<triple>/release`.
//
// Linux `--release`: the staged copy is stripped of its debug info (`strip --strip-debug`;
// the engine's release profile keeps line tables, ~4x the size of the code). The symbol
// table stays, so a panic backtrace still names functions, and the unstripped build stays in
// the target dir. macOS and Windows keep debug info outside the executable already.
// Owner: desktop agent.

import { execFileSync } from 'node:child_process';
import { copyFileSync, chmodSync, existsSync, mkdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const tauriDir = resolve(here, '..');
const repo = resolve(tauriDir, '..', '..', '..');

const UNIVERSAL_MAC = 'universal-apple-darwin';
const UNIVERSAL_SLICES = ['aarch64-apple-darwin', 'x86_64-apple-darwin'];

const args = process.argv.slice(2);
const release = args.includes('--release');
const noBuild = args.includes('--no-build');
const targetIdx = args.indexOf('--target');
const explicitTarget = targetIdx >= 0 ? args[targetIdx + 1] : undefined;
if (targetIdx >= 0 && (explicitTarget === undefined || explicitTarget.startsWith('--'))) {
  throw new Error('--target needs a target triple');
}
for (const [i, a] of args.entries()) {
  const isTargetValue = targetIdx >= 0 && i === targetIdx + 1;
  if (!isTargetValue && !['--release', '--no-build', '--target'].includes(a)) {
    throw new Error(`unknown argument ${a} (usage: stage-engine.mjs [--release] [--target <triple>] [--no-build])`);
  }
}

function hostTriple() {
  const out = execFileSync('rustc', ['-vV'], { encoding: 'utf8' });
  const line = out.split('\n').find((l) => l.startsWith('host: '));
  if (line === undefined) throw new Error('rustc -vV printed no host triple');
  return line.slice('host: '.length).trim();
}

const targetDir = process.env['CARGO_TARGET_DIR'] ?? join(repo, 'target');
const profile = release ? 'release' : 'debug';
const outDir = join(tauriDir, 'binaries');

/** @param {string} triple */
const exeSuffix = (triple) => (triple.includes('windows') ? '.exe' : '');

/**
 * Release builds for MSVC link the C runtime statically (see the header).
 * @param {string} triple
 */
const staticCrt = (triple) => release && triple.endsWith('-windows-msvc');

/**
 * Builds the engine (host build without `target`, else `--target target`) and returns the
 * path of the binary cargo produced.
 * @param {string | undefined} target
 * @param {string} triple
 */
function buildEngine(target, triple) {
  if (!noBuild) {
    const cargoArgs = ['build', '-p', 'lux-engine', '--locked', '--manifest-path', join(repo, 'Cargo.toml')];
    if (release) cargoArgs.push('--release');
    if (target !== undefined) cargoArgs.push('--target', target);
    /** @type {NodeJS.ProcessEnv} */
    const env = { ...process.env, CARGO_TARGET_DIR: targetDir };
    if (target !== undefined && staticCrt(target)) {
      const crt = '-C target-feature=+crt-static';
      // RUSTFLAGS, when set, replaces every other rustflags source: extend it instead.
      const rustflags = process.env['RUSTFLAGS'];
      if (rustflags !== undefined && rustflags !== '') env['RUSTFLAGS'] = `${rustflags} ${crt}`;
      else env[`CARGO_TARGET_${target.toUpperCase().replaceAll('-', '_')}_RUSTFLAGS`] = crt;
    }
    execFileSync('cargo', cargoArgs, { stdio: 'inherit', env });
  }
  const name = `lux-engine${exeSuffix(triple)}`;
  const built = target !== undefined ? join(targetDir, target, profile, name) : join(targetDir, profile, name);
  if (!existsSync(built)) throw new Error(`no engine binary at ${built} (build it or drop --no-build)`);
  return built;
}

/**
 * Copies `built` to `binaries/lux-engine-<triple>[.exe]`.
 * @param {string} built
 * @param {string} triple
 */
function stage(built, triple) {
  const exe = exeSuffix(triple);
  mkdirSync(outDir, { recursive: true });
  const staged = join(outDir, `lux-engine-${triple}${exe}`);
  copyFileSync(built, staged);
  if (exe === '') chmodSync(staged, 0o755);
  const strip = release && process.platform === 'linux' && triple === hostTriple();
  if (strip) execFileSync('strip', ['--strip-debug', staged], { stdio: 'inherit' });
  process.stdout.write(`staged ${built} -> ${staged}${strip ? ' (debug info stripped)' : ''}\n`);
  return staged;
}

if (explicitTarget === UNIVERSAL_MAC) {
  if (process.platform !== 'darwin') throw new Error(`${UNIVERSAL_MAC} needs macOS (lipo)`);
  const slices = UNIVERSAL_SLICES.map((t) => stage(buildEngine(t, t), t));
  mkdirSync(outDir, { recursive: true });
  const fat = join(outDir, `lux-engine-${UNIVERSAL_MAC}`);
  execFileSync('lipo', ['-create', '-output', fat, ...slices], { stdio: 'inherit' });
  chmodSync(fat, 0o755);
  const archs = execFileSync('lipo', ['-archs', fat], { encoding: 'utf8' }).trim();
  for (const want of ['arm64', 'x86_64']) {
    if (!archs.split(/\s+/).includes(want)) throw new Error(`${fat} lacks ${want} (lipo -archs: ${archs})`);
  }
  process.stdout.write(`staged lipo(${slices.join(', ')}) -> ${fat} [${archs}]\n`);
} else {
  const triple = explicitTarget ?? hostTriple();
  // A static-CRT build always names its target, so it never lands in `target/release`.
  const target = explicitTarget ?? (staticCrt(triple) ? triple : undefined);
  stage(buildEngine(target, triple), triple);
}
