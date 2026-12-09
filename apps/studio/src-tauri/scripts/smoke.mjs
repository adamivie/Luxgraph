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
//
// Package mode checks an INSTALLED (or extracted) release app, which has no `smoke` feature,
// from the outside (docs/dev/PACKAGING.md "Verification"):
//
//   node scripts/smoke.mjs --package --app <installed app executable> --engine <bundled sidecar>
//
//   package    the app is started with no LUX_ENGINE_BIN, in a throwaway home: it must spawn
//              the engine it was installed with (the running engine's executable is
//              `--engine`, found next to the app's own executable), the engine must serve
//              (runtime file, /api/v1/status with its owner token), and the Studio page must
//              load from the bundled assets and connect (the engine's `lux_api_clients`
//              gauge counts its WebSocket); the app must stay up while connected. Then a
//              real quit request: Ctrl+Q through XTEST under Xvfb (Linux, needs xdotool),
//              WM_CLOSE to the main window (Windows), the Apple Event `quit` (macOS, as the
//              Dock and loginwindow send it; the app must answer it, which it does when it
//              exits): with nothing live the app stops its engine and exits 0. Where the request
//              cannot be delivered or is not acted on within 30 s (no xdotool; macOS
//              refusing Apple Events to this runner) the app and engine are terminated
//              instead and the run says so, unless `--require-quit` makes that a failure. On Linux without a display it starts
//              its own Xvfb.

import { execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const tauriDir = resolve(here, '..');
const studioDir = resolve(tauriDir, '..');
const repo = resolve(studioDir, '..', '..');
const SCENARIOS = ['spawn', 'attach', 'restart', 'quit-keep', 'quit-stop'];
const FLAGS = ['--no-build', '--package', '--require-quit'];
const OPTIONS = ['--app', '--engine'];
/** @type {Map<string, string>} */
const options = new Map();
/** @type {string[]} */
const picked = [];
{
  const argv = process.argv.slice(2);
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i] ?? '';
    if (OPTIONS.includes(a)) {
      const v = argv[++i];
      if (v === undefined || v.startsWith('--')) throw new Error(`${a} needs a path`);
      options.set(a, v);
    } else if (a.startsWith('--')) {
      if (!FLAGS.includes(a)) throw new Error(`unknown flag ${a} (${[...FLAGS, ...OPTIONS].join(', ')})`);
    } else {
      picked.push(a);
    }
  }
}
const noBuild = process.argv.includes('--no-build');
const packageMode = process.argv.includes('--package');
const requireQuit = process.argv.includes('--require-quit');
if (packageMode && picked.length > 0) throw new Error('--package runs its own check; no scenarios');
if (!packageMode && (options.size > 0 || requireQuit))
  throw new Error('--app, --engine, --require-quit need --package');
for (const s of picked) if (!SCENARIOS.includes(s)) throw new Error(`unknown scenario ${s} (${SCENARIOS.join(', ')})`);
const scenarios = picked.length > 0 ? picked : SCENARIOS;
const exe = process.platform === 'win32' ? '.exe' : '';
const targetDir = process.env['CARGO_TARGET_DIR'] ?? join(repo, 'target');
const app = packageMode ? resolve(options.get('--app') ?? '') : join(targetDir, 'debug', `lux-studio${exe}`);
const engine = packageMode ? resolve(options.get('--engine') ?? '') : join(targetDir, 'debug', `lux-engine${exe}`);
const DEADLINE_MS = 120_000;

if (packageMode) {
  if (!options.has('--app') || !options.has('--engine')) throw new Error('--package needs --app and --engine');
  if (!existsSync(app)) throw new Error(`no app at ${app}`);
  if (!existsSync(engine)) throw new Error(`no bundled engine at ${engine}`);
} else {
  if (!existsSync(join(studioDir, 'dist', 'index.html'))) {
    throw new Error('dist/ is missing: run `pnpm build` first');
  }
  if (!noBuild) {
    execFileSync('cargo', ['build', '--features', 'smoke'], { cwd: tauriDir, stdio: 'inherit' });
  }
  if (!existsSync(app)) throw new Error(`${app} was not built`);
  if (!existsSync(engine)) throw new Error(`${engine} is missing: run \`node scripts/stage-engine.mjs\` first`);
}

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

// ---- package mode -------------------------------------------------------------------------

/**
 * The engine's runtime directory for `env` (lux_api::discovery::runtime_dir).
 * @param {NodeJS.ProcessEnv} env
 */
function runtimeDirFor(env) {
  if (process.platform === 'darwin')
    return join(env['HOME'] ?? '', 'Library', 'Application Support', 'LuxGraph', 'run');
  if (process.platform === 'win32') return join(env['LOCALAPPDATA'] ?? '', 'LuxGraph', 'run');
  return join(env['XDG_RUNTIME_DIR'] ?? '', 'luxgraph');
}

/**
 * The engines' runtime files (`engine-<port>.json`) in `dir`.
 * @param {string} dir
 * @returns {{ file: string; pid: number; port: number; bind: string; token: string }[]}
 */
function runtimeFiles(dir) {
  if (!existsSync(dir)) return [];
  /** @type {{ file: string; pid: number; port: number; bind: string; token: string }[]} */
  const out = [];
  for (const name of readdirSync(dir)) {
    if (!/^engine-\d+\.json$/.test(name)) continue;
    try {
      /** @type {unknown} */
      const raw = JSON.parse(readFileSync(join(dir, name), 'utf8'));
      const f = /** @type {{ pid: number; port: number; bind: string; token: string }} */ (raw);
      out.push({ file: join(dir, name), pid: f.pid, port: f.port, bind: f.bind, token: f.token });
    } catch {
      // Being written (the engine renames a complete temp file into place) or removed.
    }
  }
  return out;
}

/**
 * The canonical form of a path for comparisons (real path; case-folded where the file system
 * is case-insensitive by default).
 * @param {string} p
 */
function canonical(p) {
  let real = p;
  try {
    real = realpathSync.native(p);
  } catch {
    // Not there (any more): compare as given.
  }
  return process.platform === 'linux' ? real : real.toLowerCase();
}

/**
 * The executable a running process was started from.
 * @param {number} pid
 */
function processExe(pid) {
  if (process.platform === 'linux') return realpathSync(`/proc/${String(pid)}/exe`);
  if (process.platform === 'darwin') {
    return execFileSync('ps', ['-o', 'comm=', '-p', String(pid)], { encoding: 'utf8' }).trim();
  }
  return execFileSync(
    'powershell.exe',
    ['-NoProfile', '-NonInteractive', '-Command', `(Get-Process -Id ${String(pid)}).Path`],
    { encoding: 'utf8' },
  ).trim();
}

/**
 * Starts a private Xvfb (Linux without a display) and resolves with it and its display.
 * @returns {Promise<{ child: import('node:child_process').ChildProcess; display: string }>}
 */
async function startXvfb() {
  const child = spawn('Xvfb', ['-displayfd', '3', '-screen', '0', '1440x900x24', '-nolisten', 'tcp'], {
    stdio: ['ignore', 'ignore', 'pipe', 'pipe'],
  });
  const fd = child.stdio[3];
  if (fd === null || fd === undefined || !('on' in fd)) throw new Error('Xvfb: no display pipe');
  let text = '';
  let err = '';
  child.stderr?.on('data', (/** @type {Buffer} */ c) => {
    err += c.toString('utf8');
  });
  /** @type {string} */
  const display = await new Promise((res, rej) => {
    const timer = setTimeout(() => {
      rej(new Error(`Xvfb did not report a display:\n${err}`));
    }, 15_000);
    fd.on('data', (/** @type {Buffer} */ c) => {
      text += c.toString('utf8');
      const m = /^(\d+)\n/.exec(text);
      if (m !== null) {
        clearTimeout(timer);
        res(`:${m[1] ?? ''}`);
      }
    });
    child.on('error', (e) => {
      clearTimeout(timer);
      rej(new Error(`cannot start Xvfb (install xvfb): ${e.message}`));
    });
    child.on('exit', (code) => {
      clearTimeout(timer);
      rej(new Error(`Xvfb exited with ${String(code)}:\n${err}`));
    });
  });
  return { child, display };
}

/**
 * GETs an engine endpoint with the owner token.
 * @param {{ bind: string; port: number; token: string }} rt
 * @param {string} path
 */
async function engineGet(rt, path) {
  const host = rt.bind.includes(':') ? `[${rt.bind}]` : rt.bind;
  const res = await fetch(`http://${host}:${String(rt.port)}${path}`, {
    headers: { Authorization: `Bearer ${rt.token}` },
    signal: AbortSignal.timeout(5000),
  });
  const body = await res.text();
  if (!res.ok) throw new Error(`GET ${path}: HTTP ${String(res.status)} ${body.slice(0, 200)}`);
  return body;
}

/**
 * Connected WebSocket clients of the engine (`lux_api_clients`, GET /metrics).
 * @param {{ bind: string; port: number; token: string }} rt
 */
async function engineClients(rt) {
  const m = /^lux_api_clients\s+([0-9.]+)\s*$/m.exec(await engineGet(rt, '/metrics'));
  return m === null ? Number.NaN : Number(m[1]);
}

/**
 * Asks the running app to quit the way a user or the OS does. Resolves with null once the
 * request was delivered, else with why it could not be.
 * @param {number} pid
 * @param {NodeJS.ProcessEnv} env
 * @returns {Promise<string | null>}
 */
async function requestQuit(pid, env) {
  if (process.platform === 'darwin') return requestQuitMac();
  try {
    if (process.platform === 'linux') {
      // The native menu's Quit accelerator (CmdOrCtrl+Q), typed through XTEST into the focused
      // window; GTK runs window accelerators before the webview sees the key.
      const xdo = (/** @type {string[]} */ a) =>
        execFileSync('xdotool', a, { env, encoding: 'utf8', timeout: 20_000, stdio: ['ignore', 'pipe', 'pipe'] });
      const ids = xdo(['search', '--onlyvisible', '--pid', String(pid), '--name', 'LuxGraph Studio'])
        .split('\n')
        .filter((l) => l.trim() !== '');
      const wid = ids.at(0);
      if (wid === undefined) return 'no visible app window found';
      xdo(['windowfocus', '--sync', wid]);
      xdo(['key', '--clearmodifiers', 'ctrl+q']);
      return null;
    }
    if (process.platform === 'win32') {
      // WM_CLOSE to the main window only (Process.CloseMainWindow), as its close button does;
      // not `taskkill`, which also closes the event loop's hidden windows.
      const ps = `if (-not (Get-Process -Id ${String(pid)}).CloseMainWindow()) { exit 3 }`;
      execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', ps], {
        stdio: ['ignore', 'inherit', 'pipe'],
        timeout: 20_000,
      });
      return null;
    }
    return `no quit request for ${process.platform}`;
  } catch (err) {
    const e = /** @type {Error & { stderr?: Buffer | string }} */ (err);
    const detail = e.stderr === undefined ? '' : String(e.stderr).trim();
    return `${e.message}${detail === '' ? '' : `: ${detail}`}`;
  }
}

/**
 * macOS: sends the bundle the `quit` Apple Event (what the Dock's Quit, a script and
 * loginwindow send; AppKit would terminate the app on it without the quit flow, so the app
 * installs its own handler). The app answers once it decided: at its exit, or
 * `userCanceledErr` if the user cancels, so this resolves when the app is about to exit.
 * Asynchronous: the app's output pipes keep draining while it quits.
 * @returns {Promise<string | null>}
 */
function requestQuitMac() {
  const bundle = resolve(app, '..', '..', '..');
  if (!bundle.endsWith('.app')) return Promise.resolve(`${app} is not inside an .app bundle`);
  const script = `Application(${JSON.stringify(bundle)}).quit()`;
  return new Promise((done) => {
    const p = spawn('osascript', ['-l', 'JavaScript', '-e', script], { stdio: ['ignore', 'inherit', 'pipe'] });
    let stderr = '';
    p.stderr.on('data', (/** @type {Buffer} */ c) => {
      stderr += c.toString('utf8');
    });
    const timer = setTimeout(() => {
      p.kill('SIGKILL');
      done('osascript got no answer to `quit` within 30 s');
    }, 30_000);
    p.on('error', (e) => {
      clearTimeout(timer);
      done(`osascript: ${e.message}`);
    });
    p.on('exit', (code, signal) => {
      clearTimeout(timer);
      const detail = stderr.trim() === '' ? '' : `: ${stderr.trim()}`;
      done(code === 0 ? null : `osascript exited with ${String(code ?? signal)}${detail}`);
    });
  });
}

/**
 * The package check (see the header); resolves with a failure message, or null on success.
 * @returns {Promise<string | null>}
 */
async function runPackage() {
  const scratch = mkdtempSync(join(tmpdir(), 'lux-studio-smoke-package-'));
  /** @type {NodeJS.ProcessEnv} */
  const env = envFor(scratch);
  // The installed app must find its own engine, exactly as on a user's machine.
  delete env['LUX_ENGINE_BIN'];
  delete env['LUX_STUDIO_SMOKE'];
  delete env['LUX_STUDIO_SMOKE_SCENARIO'];
  /** @type {import('node:child_process').ChildProcess | null} */
  let xvfb = null;
  /** @type {import('node:child_process').ChildProcess | null} */
  let child = null;
  /** @type {number | null} */
  let enginePid = null;
  try {
    const version = execFileSync(engine, ['--version'], { encoding: 'utf8', env, timeout: 30_000 }).trim();
    process.stdout.write(`smoke[package]: bundled engine: ${version}\n`);

    if (process.platform === 'linux' && !hasDisplay()) {
      const x = await startXvfb();
      xvfb = x.child;
      env['DISPLAY'] = x.display;
      delete env['WAYLAND_DISPLAY'];
      process.stdout.write(`smoke[package]: Xvfb on ${x.display}\n`);
    }

    const runDir = runtimeDirFor(env);
    const proc = spawn(app, [], { env, stdio: ['ignore', 'pipe', 'pipe'] });
    child = proc;
    /** @type {{ code: number | null; signal: NodeJS.Signals | null } | null} */
    let exited = null;
    /** @type {Promise<{ code: number | null; signal: NodeJS.Signals | null }>} */
    const exit = new Promise((r) => {
      proc.on('exit', (code, signal) => {
        exited = { code, signal };
        r(exited);
      });
    });
    proc.on('error', (e) => {
      process.stderr.write(`smoke[package]: cannot start ${app}: ${e.message}\n`);
    });
    /** The shell's own report that it cannot run the engine (`sidecar event=Failed …`). */
    let sidecarFailed = /** @type {string | null} */ (null);
    const watch = (/** @type {NodeJS.WriteStream} */ stream) => {
      let pending = '';
      return (/** @type {Buffer} */ c) => {
        stream.write(c);
        pending += c.toString('utf8');
        const lines = pending.split('\n');
        pending = lines.pop() ?? '';
        sidecarFailed ??= lines.find((l) => l.includes('sidecar event=Failed')) ?? null;
      };
    };
    proc.stdout.on('data', watch(process.stdout));
    proc.stderr.on('data', watch(process.stderr));
    const appPid = proc.pid;
    if (appPid === undefined) return `cannot start ${app}`;
    const gone = () => {
      if (sidecarFailed !== null) return `the app cannot run its engine: ${sidecarFailed.trim()}`;
      return exited === null ? null : `the app exited early (${String(exited.code ?? exited.signal)})`;
    };

    // 1. The app spawns the engine it was installed with.
    const deadline = Date.now() + DEADLINE_MS;
    /** @type {{ file: string; pid: number; port: number; bind: string; token: string } | undefined} */
    let rt;
    while (rt === undefined) {
      const early = gone();
      if (early !== null) return early;
      if (Date.now() > deadline) return `no engine runtime file in ${runDir} after ${String(DEADLINE_MS / 1000)} s`;
      const files = runtimeFiles(runDir);
      if (files.length > 1) return `more than one engine is running: ${files.map((f) => f.file).join(', ')}`;
      rt = files[0];
      if (rt === undefined) await sleep(250);
    }
    enginePid = rt.pid;
    const running = processExe(rt.pid);
    process.stdout.write(`smoke[package]: engine pid ${String(rt.pid)} on port ${String(rt.port)}: ${running}\n`);
    if (canonical(running) !== canonical(engine)) {
      return `the app started ${running}, not its bundled engine ${engine}`;
    }

    // 2. The engine serves, with the owner token from its runtime file.
    /** @type {string | null} */
    let status = null;
    while (status === null) {
      const early = gone();
      if (early !== null) return early;
      if (Date.now() > deadline) return 'the engine never answered /api/v1/status';
      try {
        status = await engineGet(rt, '/api/v1/status');
      } catch {
        await sleep(250);
      }
    }
    process.stdout.write(`smoke[package]: /api/v1/status: ${status.slice(0, 300)}\n`);

    // 3. The Studio page (the bundled build on tauri://localhost) connects to the engine.
    let clients = 0;
    while (!(clients >= 1)) {
      const early = gone();
      if (early !== null) return early;
      if (Date.now() > deadline)
        return `the Studio page never connected to the engine (lux_api_clients ${String(clients)})`;
      clients = await engineClients(rt).catch(() => 0);
      if (!(clients >= 1)) await sleep(250);
    }
    process.stdout.write(`smoke[package]: the Studio page is connected (lux_api_clients ${String(clients)})\n`);
    // ...and stays up and connected.
    await sleep(5000);
    {
      const early = gone();
      if (early !== null) return early;
      clients = await engineClients(rt);
      if (!(clients >= 1)) return `the Studio page disconnected (lux_api_clients ${String(clients)})`;
      if (!alive(rt.pid)) return `the engine ${String(rt.pid)} died`;
    }

    // 4. Quit: nothing is live, so the app stops its own engine and exits 0.
    const terminate = async (/** @type {string} */ note) => {
      process.stdout.write(`smoke[package]: WARNING: ${note}; terminating the app and the engine instead\n`);
      proc.kill('SIGTERM');
      if (!(await waitAlive(appPid, false, 5000))) proc.kill('SIGKILL');
      await exit;
      await stopEngine(rt.pid);
    };
    const refused = await requestQuit(appPid, env);
    if (refused !== null) {
      const note = `quit request not delivered (${refused})`;
      if (requireQuit) return note;
      await terminate(note);
      return null;
    }
    process.stdout.write('smoke[package]: quit requested\n');
    const done = await Promise.race([exit, sleep(30_000).then(() => null)]);
    if (done === null) {
      // Delivered, as far as the sender can tell, but not acted on: on macOS an Apple Event
      // can be swallowed (automation consent) without an error.
      const note = 'no exit 30 s after the quit request';
      if (requireQuit) return note;
      await terminate(note);
      return null;
    }
    if (done.code !== 0) return `the app exited with ${String(done.code ?? done.signal)} after the quit request`;
    if (!(await waitAlive(rt.pid, false, 15_000))) return `engine ${String(rt.pid)} is still running after the quit`;
    if (existsSync(rt.file)) return `the engine left its runtime file ${rt.file}`;
    await sleep(2000);
    const leftovers = webkitLeftovers(scratch);
    if (leftovers.length > 0) return `WebKit processes outlived the app: ${leftovers.join(', ')}`;
    process.stdout.write('smoke[package]: the app quit and stopped its engine\n');
    return null;
  } finally {
    if (child !== null && child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
    if (enginePid !== null && alive(enginePid)) await stopEngine(enginePid);
    if (xvfb !== null) xvfb.kill('SIGTERM');
    try {
      rmSync(scratch, { recursive: true, force: true });
    } catch {
      // A lingering engine on Windows can hold its log open for a moment; the OS cleans tmp.
    }
  }
}

if (packageMode) {
  process.stdout.write(`\nsmoke[package]: start (${app}, engine ${engine})\n`);
  const err = await runPackage();
  process.stdout.write(`smoke[package]: ${err === null ? 'PASS' : `FAIL: ${err}`}\n`);
  process.exit(err === null ? 0 : 1);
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
