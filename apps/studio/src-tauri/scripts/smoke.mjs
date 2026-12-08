#!/usr/bin/env node
// Headless launch checks of the desktop app against the real engine (docs/dev/M1c-B3.md §4.9).
// Builds `lux-studio` with the `smoke` feature (embeds `dist/`, adds `smoke_report`), then runs
// each scenario in its own throwaway home/data/config/runtime directory with
// LUX_STUDIO_SMOKE=1 and LUX_STUDIO_SMOKE_SCENARIO=<name>, reads the app's verdict line and
// checks what is left of the engine after the app exited:
//
//   spawn      the shell spawns the engine, the webview connects with the owner token and
//              loads the document; the app stops the engine and exits 0 (engine gone).
//   attach     an engine started here first; the shell attaches through the runtime file (not
//              as its owner) and exits 0 leaving it running (checked, then stopped here).
//   restart    after the first live session this script SIGKILLs the engine; the shell
//              restarts it and the window reconnects to the new process; exit 0, engine gone.
//   quit-keep  the spawned engine runs armed (a show running); a quit request brings up the
//              Studio's quit dialog listing the armed outputs; "Quit Studio, keep show running"
//              exits 0 and the engine keeps running (checked, then stopped here).
//   quit-stop  the same dialog; "Stop engine and quit" exits 0 and the engine is gone.
//
//   node scripts/smoke.mjs [--no-build] [scenario ...]     (default: every scenario)
//
// Needs `pnpm build` (dist/) and the staged engine (`node scripts/stage-engine.mjs`).
// On Linux without a display it runs under `xvfb-run`. Uses CARGO_TARGET_DIR when set.

import { execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const tauriDir = resolve(here, '..');
const studioDir = resolve(tauriDir, '..');
const repo = resolve(studioDir, '..', '..');
const SCENARIOS = ['spawn', 'attach', 'restart', 'quit-keep', 'quit-stop'];
const noBuild = process.argv.includes('--no-build');
const picked = process.argv.slice(2).filter((a) => !a.startsWith('--'));
for (const s of picked) if (!SCENARIOS.includes(s)) throw new Error(`unknown scenario ${s} (${SCENARIOS.join(', ')})`);
const scenarios = picked.length > 0 ? picked : SCENARIOS;
const exe = process.platform === 'win32' ? '.exe' : '';
const targetDir = process.env['CARGO_TARGET_DIR'] ?? join(repo, 'target');
const app = join(targetDir, 'debug', `lux-studio${exe}`);
const engine = join(targetDir, 'debug', `lux-engine${exe}`);
const DEADLINE_MS = 120_000;

if (!existsSync(join(studioDir, 'dist', 'index.html'))) {
  throw new Error('dist/ is missing: run `pnpm build` first');
}
if (!noBuild) {
  execFileSync('cargo', ['build', '--features', 'smoke'], { cwd: tauriDir, stdio: 'inherit' });
}
if (!existsSync(app)) throw new Error(`${app} was not built`);
if (!existsSync(engine)) throw new Error(`${engine} is missing: run \`node scripts/stage-engine.mjs\` first`);

/** @param {number} ms */
const sleep = (ms) =>
  new Promise((r) => {
    setTimeout(r, ms);
  });

/** @param {number} pid */
function alive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    // EPERM: it exists but belongs to someone else (not ours, but alive).
    return err instanceof Error && 'code' in err && err.code === 'EPERM';
  }
}

/**
 * Waits until `pid` is alive (`want` true) or gone (`want` false).
 * @param {number} pid
 * @param {boolean} want
 * @param {number} ms
 */
async function waitAlive(pid, want, ms) {
  const deadline = Date.now() + ms;
  while (alive(pid) !== want) {
    if (Date.now() > deadline) return false;
    await sleep(100);
  }
  return true;
}

/**
 * Linux: pids of WebKit helper processes (web, network, GPU) started for this scenario, found by
 * the scratch HOME in their environment (they re-parent to init once the app is gone).
 * @param {string} scratch
 * @returns {number[]}
 */
function webkitLeftovers(scratch) {
  if (process.platform !== 'linux') return [];
  const home = `HOME=${scratch}\0`;
  /** @type {number[]} */
  const found = [];
  for (const entry of readdirSync('/proc')) {
    if (!/^\d+$/.test(entry)) continue;
    try {
      const comm = readFileSync(`/proc/${entry}/comm`, 'utf8');
      if (!comm.startsWith('WebKit')) continue;
      if (readFileSync(`/proc/${entry}/environ`, 'latin1').includes(home)) found.push(Number(entry));
    } catch {
      // Gone meanwhile, or not ours to read.
    }
  }
  return found;
}

/** @param {string} scratch */
function envFor(scratch) {
  return {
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
    ...(process.platform === 'win32'
      ? { APPDATA: join(scratch, 'roaming'), LOCALAPPDATA: join(scratch, 'local') }
      : {}),
  };
}

function hasDisplay() {
  return (process.env['DISPLAY'] ?? '') !== '' || (process.env['WAYLAND_DISPLAY'] ?? '') !== '';
}

/**
 * Starts an engine the way a user does outside the app (`attach`), waits until it serves.
 * @param {NodeJS.ProcessEnv} env
 * @returns {Promise<import('node:child_process').ChildProcess>}
 */
async function startIndependentEngine(env) {
  const child = spawn(engine, ['studio', '--sidecar', '--port', '0', '--gpu', 'off'], {
    env,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let out = '';
  const onData = (/** @type {Buffer} */ chunk) => {
    out += chunk.toString('utf8');
  };
  child.stdout.on('data', onData);
  child.stderr.on('data', onData);
  const deadline = Date.now() + 60_000;
  while (!out.includes('control: running')) {
    if (child.exitCode !== null) throw new Error(`the independent engine exited:\n${out}`);
    if (Date.now() > deadline) throw new Error(`the independent engine did not start:\n${out}`);
    await sleep(100);
  }
  return child;
}

/**
 * Stops an engine left running on purpose and waits for it.
 * @param {number} pid
 */
async function stopEngine(pid) {
  try {
    process.kill(pid, 'SIGTERM');
  } catch {
    return;
  }
  if (!(await waitAlive(pid, false, 15_000))) {
    try {
      process.kill(pid, 'SIGKILL');
    } catch {
      // Already gone.
    }
  }
}

/**
 * Runs one scenario; resolves with a failure message, or null on success.
 * @param {string} scenario
 * @returns {Promise<string | null>}
 */
async function run(scenario) {
  const scratch = mkdtempSync(join(tmpdir(), `lux-studio-smoke-${scenario}-`));
  const env = { ...envFor(scratch), LUX_STUDIO_SMOKE_SCENARIO: scenario };
  /** @type {import('node:child_process').ChildProcess | null} */
  let independent = null;
  /** @type {number[]} */
  const pids = [];
  try {
    if (scenario === 'attach') independent = await startIndependentEngine(env);

    const [cmd, args] =
      process.platform === 'linux' && !hasDisplay()
        ? ['xvfb-run', ['--auto-servernum', '--server-args=-screen 0 1440x900x24', app]]
        : [app, []];
    const child = spawn(cmd, args, { env, stdio: ['ignore', 'pipe', 'pipe'] });
    /** What the app printed: its verdict (null until then) and whether the engine was killed. */
    const seen = { verdict: /** @type {string | null} */ (null), killed: false, pending: '' };
    const onLine = (/** @type {string} */ line) => {
      const live = /lux-studio smoke: live: pid=(\d+) spawned=(true|false)/.exec(line);
      if (live !== null) {
        const pid = Number(live[1]);
        if (!pids.includes(pid)) pids.push(pid);
        if (scenario === 'restart' && !seen.killed) {
          seen.killed = true;
          process.stdout.write(`smoke[${scenario}]: killing engine ${String(pid)}\n`);
          process.kill(pid, 'SIGKILL');
        }
        return;
      }
      const m = /lux-studio smoke: (ok: .*|FAILED: .*)/.exec(line);
      if (m !== null && seen.verdict === null) seen.verdict = m[1] ?? null;
    };
    const onData = (/** @type {NodeJS.WriteStream} */ stream) => (/** @type {Buffer} */ chunk) => {
      const text = chunk.toString('utf8');
      stream.write(text);
      seen.pending += text;
      const lines = seen.pending.split('\n');
      seen.pending = lines.pop() ?? '';
      for (const line of lines) onLine(line);
    };
    child.stdout.on('data', onData(process.stdout));
    child.stderr.on('data', onData(process.stderr));
    const timer = setTimeout(() => {
      console.error(`smoke[${scenario}]: no exit after ${String(DEADLINE_MS / 1000)} s; killing the app`);
      child.kill('SIGKILL');
    }, DEADLINE_MS);
    /** @type {{ code: number | null; signal: NodeJS.Signals | null }} */
    const exit = await new Promise((r) => {
      child.on('exit', (code, signal) => {
        r({ code, signal });
      });
    });
    clearTimeout(timer);
    if (seen.pending !== '') onLine(seen.pending);
    const verdict = seen.verdict;

    if (exit.code !== 0)
      return `the app exited with ${String(exit.code ?? exit.signal)} (verdict ${verdict ?? 'none'})`;
    // Quitting must take the WebKit processes with it: a web process left behind keeps the
    // Studio page running (rendering, reconnecting) with nobody to show it to.
    await sleep(2000);
    const leftovers = webkitLeftovers(scratch);
    if (leftovers.length > 0) return `WebKit processes outlived the app: ${leftovers.join(', ')}`;
    if (!(verdict?.startsWith('ok') ?? false)) return `verdict ${verdict ?? 'none'}`;
    const last = pids.at(-1);
    if (last === undefined) return 'no live session was reported';
    if (scenario === 'restart' && pids.length < 2) return `no restarted engine (pids ${pids.join(', ')})`;
    if (scenario.startsWith('quit-') && !(verdict?.includes('Outputs are armed.') ?? false))
      return `quit dialog: ${verdict ?? 'none'}`;

    const keeps = scenario === 'attach' || scenario === 'quit-keep';
    if (keeps) {
      if (!alive(last)) return `engine ${String(last)} did not survive the app`;
      if (scenario === 'attach' && independent?.pid !== last)
        return `attached to ${String(last)}, not to the running engine ${String(independent?.pid)}`;
      await stopEngine(last);
    } else {
      for (const pid of pids) {
        if (!(await waitAlive(pid, false, 10_000))) return `engine ${String(pid)} is still running after the app quit`;
      }
    }
    return null;
  } finally {
    for (const pid of pids) if (alive(pid)) await stopEngine(pid);
    if (independent?.pid !== undefined && alive(independent.pid)) await stopEngine(independent.pid);
    try {
      rmSync(scratch, { recursive: true, force: true });
    } catch {
      // A lingering engine on Windows can hold its log open for a moment; the OS cleans tmp.
    }
  }
}

let failed = 0;
for (const scenario of scenarios) {
  process.stdout.write(`\nsmoke[${scenario}]: start\n`);
  const err = await run(scenario);
  process.stdout.write(`smoke[${scenario}]: ${err === null ? 'PASS' : `FAIL: ${err}`}\n`);
  if (err !== null) failed++;
}
process.stdout.write(`\nsmoke: ${String(scenarios.length - failed)}/${String(scenarios.length)} scenarios passed\n`);
process.exit(failed === 0 ? 0 : 1);
