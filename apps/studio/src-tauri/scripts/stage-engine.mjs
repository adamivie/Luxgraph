#!/usr/bin/env node
// Stages the lux-engine sidecar for the Tauri bundler (`bundle.externalBin`), which expects
// `binaries/lux-engine-<target-triple>[.exe]` next to tauri.conf.json at build time
// (tauri-build checks for it even for `cargo build`). See docs/dev/M1c-B3.md §4.6.
//
//   node scripts/stage-engine.mjs [--release] [--target <triple>] [--no-build]
//
// Builds `lux-engine` in the repo's root (engine) workspace with the shared target dir
// (CARGO_TARGET_DIR, else <repo>/target), then copies it. Owner: desktop agent.

import { execFileSync } from 'node:child_process';
import { copyFileSync, chmodSync, existsSync, mkdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const tauriDir = resolve(here, '..');
const repo = resolve(tauriDir, '..', '..', '..');

const args = process.argv.slice(2);
const release = args.includes('--release');
const noBuild = args.includes('--no-build');
const targetIdx = args.indexOf('--target');
const explicitTarget = targetIdx >= 0 ? args[targetIdx + 1] : undefined;
if (targetIdx >= 0 && (explicitTarget === undefined || explicitTarget.startsWith('--'))) {
  throw new Error('--target needs a target triple');
}

function hostTriple() {
  const out = execFileSync('rustc', ['-vV'], { encoding: 'utf8' });
  const line = out.split('\n').find((l) => l.startsWith('host: '));
  if (line === undefined) throw new Error('rustc -vV printed no host triple');
  return line.slice('host: '.length).trim();
}

const triple = explicitTarget ?? hostTriple();
const exe = triple.includes('windows') ? '.exe' : '';
const targetDir = process.env['CARGO_TARGET_DIR'] ?? join(repo, 'target');
const profile = release ? 'release' : 'debug';

if (!noBuild) {
  const cargoArgs = ['build', '-p', 'lux-engine', '--manifest-path', join(repo, 'Cargo.toml')];
  if (release) cargoArgs.push('--release');
  if (explicitTarget !== undefined) cargoArgs.push('--target', explicitTarget);
  execFileSync('cargo', cargoArgs, { stdio: 'inherit', env: { ...process.env, CARGO_TARGET_DIR: targetDir } });
}

const built =
  explicitTarget !== undefined
    ? join(targetDir, explicitTarget, profile, `lux-engine${exe}`)
    : join(targetDir, profile, `lux-engine${exe}`);
if (!existsSync(built)) throw new Error(`no engine binary at ${built} (build it or drop --no-build)`);

const outDir = join(tauriDir, 'binaries');
mkdirSync(outDir, { recursive: true });
const staged = join(outDir, `lux-engine-${triple}${exe}`);
copyFileSync(built, staged);
if (exe === '') chmodSync(staged, 0o755);
process.stdout.write(`staged ${built} -> ${staged}\n`);
