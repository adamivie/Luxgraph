#!/usr/bin/env node
// Headless launch check of the desktop app (docs/dev/M1c-B3.md §4.8): builds `lux-studio`
// with the `smoke` feature (embeds `dist/`, adds `smoke_report`), runs it with
// LUX_STUDIO_SMOKE=1 in a throwaway home/data/config/runtime directory, and waits for the
// app's verdict: the shell spawns the engine, the webview connects with the owner token,
// loads the document and reports `lux-studio smoke: ok`; the app then stops the engine and
// exits 0. Anything else (no engine, no connection, a crash, 60 s) fails.
//
//   node scripts/smoke.mjs [--no-build]
//
// Needs `pnpm build` (dist/) and the staged engine (`node scripts/stage-engine.mjs`).
// On Linux without a display it runs under `xvfb-run`. Uses CARGO_TARGET_DIR when set.
// Owner: desktop agent.

import { execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const tauriDir = resolve(here, '..');
const studioDir = resolve(tauriDir, '..');
const repo = resolve(studioDir, '..', '..');
const noBuild = process.argv.includes('--no-build');
const exe = process.platform === 'win32' ? '.exe' : '';
const targetDir = process.env['CARGO_TARGET_DIR'] ?? join(repo, 'target');
const app = join(targetDir, 'debug', `lux-studio${exe}`);
const engine = join(targetDir, 'debug', `lux-engine${exe}`);
const DEADLINE_MS = 90_000;

if (!existsSync(join(studioDir, 'dist', 'index.html'))) {
  throw new Error('dist/ is missing: run `pnpm build` first');
}
if (!noBuild) {
  execFileSync('cargo', ['build', '--features', 'smoke'], { cwd: tauriDir, stdio: 'inherit' });
}
if (!existsSync(app)) throw new Error(`${app} was not built`);
if (!existsSync(engine)) throw new Error(`${engine} is missing: run \`node scripts/stage-engine.mjs\` first`);

const scratch = mkdtempSync(join(tmpdir(), 'lux-studio-smoke-'));
const env = {
  ...process.env,
  LUX_STUDIO_SMOKE: '1',
  LUX_ENGINE_BIN: engine,
  LUX_STUDIO_LOG: 'info',
  LUX_GPU: '0',
  NO_COLOR: '1',
  // Nothing of the user's: engine data, config, runtime files, window state, WebView caches.
  HOME: scratch,
  XDG_CONFIG_HOME: join(scratch, 'config'),
  XDG_DATA_HOME: join(scratch, 'data'),
  XDG_CACHE_HOME: join(scratch, 'cache'),
  XDG_RUNTIME_DIR: join(scratch, 'run'),
  LUXGRAPH_DATA_DIR: join(scratch, 'lux-data'),
  LUXGRAPH_CONFIG_DIR: join(scratch, 'lux-config'),
  LUXGRAPH_CACHE_DIR: join(scratch, 'lux-cache'),
  ...(process.platform === 'win32' ? { APPDATA: join(scratch, 'roaming'), LOCALAPPDATA: join(scratch, 'local') } : {}),
};

function hasDisplay() {
  return (process.env['DISPLAY'] ?? '') !== '' || (process.env['WAYLAND_DISPLAY'] ?? '') !== '';
}

const [cmd, args] =
  process.platform === 'linux' && !hasDisplay()
    ? ['xvfb-run', ['--auto-servernum', '--server-args=-screen 0 1440x900x24', app]]
    : [app, []];

const child = spawn(cmd, args, { env, stdio: ['ignore', 'pipe', 'pipe'] });
/** @type {string | null} */
let verdict = null;
/**
 * Echoes the app's output and picks up the verdict line.
 * @param {NodeJS.WriteStream} stream
 * @returns {(chunk: Buffer) => void}
 */
const onData = (stream) => (chunk) => {
  const text = chunk.toString('utf8');
  stream.write(text);
  const m = /lux-studio smoke: (ok|FAILED.*)/.exec(text);
  if (m !== null && verdict === null) verdict = m[1] ?? null;
};
child.stdout.on('data', onData(process.stdout));
child.stderr.on('data', onData(process.stderr));

const timer = setTimeout(() => {
  console.error(`smoke: no verdict after ${String(DEADLINE_MS / 1000)} s; killing the app`);
  child.kill('SIGKILL');
}, DEADLINE_MS);

child.on('exit', (code, signal) => {
  clearTimeout(timer);
  try {
    rmSync(scratch, { recursive: true, force: true });
  } catch {
    // A lingering engine on Windows can hold its log open for a moment; the OS cleans tmp.
  }
  const ok = code === 0 && verdict === 'ok';
  process.stdout.write(
    `smoke: exit ${String(code ?? signal)}, verdict ${verdict ?? 'none'} -> ${ok ? 'PASS' : 'FAIL'}\n`,
  );
  process.exit(ok ? 0 : 1);
});
