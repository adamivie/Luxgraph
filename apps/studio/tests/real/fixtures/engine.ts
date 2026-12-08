/**
 * The real `lux-engine` for the `real` Playwright project: one process per
 * test, started the way a user starts the app (`lux-engine studio`), on a
 * temporary copy of `examples/first-light`, serving the Studio build that the
 * Playwright web-server step just produced (`apps/studio/dist`) on its own
 * origin.
 *
 * Every per-user directory (runtime, data, config, state, cache) is redirected
 * into the test's temporary folder, so runs never touch the user's projects,
 * tokens, recent list or runtime files, and parallel runs cannot see each
 * other. The port is discovered from the runtime file the engine writes on
 * bind (`<runtime_dir>/luxgraph/engine-<port>.json`, RUNNING.md §7), matched
 * by pid so a stale file from a killed predecessor is never mistaken for the
 * live engine. Restarts reuse the same port and directories, as a user
 * relaunching the app would.
 */

import { type ChildProcess, spawn } from 'node:child_process';
import { cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

import { EngineProbe } from './probe';

/** Repository root. */
export const REPO = fileURLToPath(new URL('../../../../..', import.meta.url));
/** The Studio build the engine serves (built by the Playwright web-server step). */
export const STUDIO_DIST = join(REPO, 'apps/studio/dist');
/** The engine binary: `LUX_ENGINE_BIN`, else the workspace debug build. */
export const ENGINE_BIN = envPath('LUX_ENGINE_BIN') ?? join(REPO, 'target/debug/lux-engine');
/** The virtual receiver: `LUX_RECV_BIN`, else the workspace debug build. */
export const RECV_BIN = envPath('LUX_RECV_BIN') ?? join(REPO, 'target/debug/lux-recv');
/** The bundled examples a test can run (`EngineOptions.example`). */
export type ExampleName = 'first-light' | 'neon-garden';
/** The demo project the tests copy by default. */
export const EXAMPLE_PROJECT = join(REPO, 'examples/first-light');
const exampleDir = (name: ExampleName): string => join(REPO, 'examples', name);

/** First Light's stage: 300 roofline + 32 × 16 matrix pixels (RUNNING.md §2). */
export const FIRST_LIGHT_PIXELS = 812;

const START_TIMEOUT_MS = 60_000;
const STOP_TIMEOUT_MS = 15_000;
/** Consecutive master frames, with no render stall reported, that make a booted engine settled. */
const SETTLED_FRAMES = 5;
const LOG_LIMIT = 256 * 1024;

function envPath(name: string): string | undefined {
  const v = process.env[name];
  return v === undefined || v === '' ? undefined : v;
}

/** Fails early, with the command that fixes it, when a binary or the Studio build is missing. */
export function requireArtifacts(): void {
  const missing: string[] = [];
  if (!existsSync(ENGINE_BIN))
    missing.push(`engine binary ${ENGINE_BIN} (cargo build -p lux-engine, or LUX_ENGINE_BIN)`);
  if (!existsSync(join(STUDIO_DIST, 'index.html'))) missing.push(`Studio build ${STUDIO_DIST} (pnpm build)`);
  if (missing.length > 0) throw new Error(`The real-engine suite needs:\n  ${missing.join('\n  ')}`);
}

interface RuntimeFile {
  readonly pid: number;
  readonly port: number;
  readonly token: string;
}

function parseRuntimeFile(text: string): RuntimeFile | null {
  let v: unknown;
  try {
    v = JSON.parse(text);
  } catch {
    // Written while we read it: try again on the next poll.
    return null;
  }
  if (typeof v !== 'object' || v === null) return null;
  const r = v as Record<string, unknown>;
  const { pid, port, token } = r;
  if (typeof pid !== 'number' || typeof port !== 'number' || typeof token !== 'string') return null;
  return { pid, port, token };
}

const sleep = (ms: number): Promise<void> =>
  new Promise((resolve) => {
    setTimeout(resolve, ms);
  });

export interface EngineOptions {
  /** Arm output at start (`--arm`); default false (the Studio arms it in tests that need it). */
  readonly arm?: boolean;
  /**
   * `copy` (default): a temporary copy of `examples/first-light`, opened with `--project`.
   * `default`: no `--project`; the engine seeds its default project from the bundled example.
   */
  readonly project?: 'copy' | 'default';
  /**
   * The example copied by `project: 'copy'`: `first-light` (default) or `neon-garden` (the
   * showcase: clip slots on the Projector track, inserts, a return bus).
   */
  readonly example?: ExampleName;
  /** Resume window of dropped sessions (`--session-keep-s`, test flag; default 60 s). */
  readonly sessionKeepS?: number;
  /**
   * Render backend (`--gpu`): `auto` (the engine default: GPU when an adapter initialises,
   * else CPU), `off` (CPU only) or `require` (fail without a GPU). Unset: the engine default.
   */
  readonly gpu?: GpuMode;
}

/** The engine's `--gpu` modes. */
export type GpuMode = 'auto' | 'off' | 'require';

/**
 * The GPU mode of a test that wants the GPU backend: `require` where a GPU is guaranteed
 * (`LUX_REQUIRE_GPU=1`, CI's lavapipe), else `auto` (the CPU backend where there is none).
 */
export const GPU_WANTED: GpuMode = envPath('LUX_REQUIRE_GPU') === '1' ? 'require' : 'auto';

/** How an engine process ended. */
export interface EngineExit {
  readonly code: number | null;
  readonly signal: NodeJS.Signals | null;
}

export class EngineProcess {
  /** The temporary folder holding every per-user directory of this engine. */
  readonly root: string;
  /** The project directory (`copy`), or null until the engine reports the seeded one. */
  readonly projectDir: string | null;
  private readonly env: Record<string, string>;
  private readonly opts: Required<Omit<EngineOptions, 'sessionKeepS' | 'gpu'>> &
    Pick<EngineOptions, 'sessionKeepS' | 'gpu'>;
  private proc: ChildProcess | null = null;
  private exited: Promise<EngineExit> | null = null;
  private runtime: RuntimeFile | null = null;
  private fixedPort = 0;
  private logText = '';
  private launches = 0;

  private constructor(opts: EngineOptions) {
    this.opts = {
      arm: opts.arm ?? false,
      project: opts.project ?? 'copy',
      example: opts.example ?? 'first-light',
      ...(opts.sessionKeepS === undefined ? {} : { sessionKeepS: opts.sessionKeepS }),
      ...(opts.gpu === undefined ? {} : { gpu: opts.gpu }),
    };
    this.root = mkdtempSync(join(tmpdir(), 'lux-real-'));
    for (const sub of ['run', 'data', 'config', 'state', 'cache', 'projects']) {
      mkdirSync(join(this.root, sub), { mode: 0o700 });
    }
    if (this.opts.project === 'copy') {
      this.projectDir = join(this.root, 'projects', this.opts.example);
      cpSync(exampleDir(this.opts.example), this.projectDir, { recursive: true });
    } else {
      this.projectDir = null;
    }
    const env: Record<string, string> = {};
    for (const [k, v] of Object.entries(process.env)) if (v !== undefined) env[k] = v;
    Object.assign(env, {
      XDG_RUNTIME_DIR: join(this.root, 'run'),
      XDG_DATA_HOME: join(this.root, 'data'),
      XDG_CONFIG_HOME: join(this.root, 'config'),
      XDG_STATE_HOME: join(this.root, 'state'),
      XDG_CACHE_HOME: join(this.root, 'cache'),
      LUXGRAPH_DATA_DIR: join(this.root, 'data', 'luxgraph'),
      LUX_LOG: process.env['LUX_LOG'] ?? 'info',
      NO_COLOR: '1',
    });
    this.env = env;
  }

  /** Starts an engine on a free port (`--port 0`) and waits until it serves. */
  static async start(opts: EngineOptions = {}): Promise<EngineProcess> {
    requireArtifacts();
    const engine = new EngineProcess(opts);
    try {
      await engine.launch();
    } catch (err) {
      await engine.dispose();
      throw err;
    }
    return engine;
  }

  get port(): number {
    return this.live().port;
  }

  /** The page the engine serves: `http://127.0.0.1:<port>/`. */
  get url(): string {
    return `http://127.0.0.1:${String(this.port)}/`;
  }

  /** The local owner token from the runtime file (scripts and probes, never the browser). */
  get ownerToken(): string {
    return this.live().token;
  }

  get running(): boolean {
    return this.proc !== null && this.proc.exitCode === null && this.proc.signalCode === null;
  }

  /** stdout + stderr of every launch so far (bounded). */
  get log(): string {
    return this.logText;
  }

  /** The project the engine runs: the copy, or the seeded default project. */
  get project(): string {
    return this.projectDir ?? join(this.root, 'data', 'luxgraph', 'projects', 'first-light');
  }

  /** Stops the engine with `signal` and waits for it to exit (SIGKILL after a timeout). */
  async stop(signal: NodeJS.Signals = 'SIGTERM'): Promise<EngineExit> {
    const proc = this.proc;
    const exited = this.exited;
    if (proc === null || exited === null) return { code: null, signal: null };
    if (this.running) proc.kill(signal);
    const timer = setTimeout(() => {
      this.appendLog(`\n[e2e] engine did not stop within ${String(STOP_TIMEOUT_MS)} ms after ${signal}; SIGKILL\n`);
      proc.kill('SIGKILL');
    }, STOP_TIMEOUT_MS);
    try {
      return await exited;
    } finally {
      clearTimeout(timer);
      this.proc = null;
      this.exited = null;
      this.runtime = null;
    }
  }

  /** Simulates a crash: SIGKILL, no shutdown path, the runtime file and project lock stay behind. */
  crash(): Promise<EngineExit> {
    return this.stop('SIGKILL');
  }

  /** Starts the engine again on the same port, project and directories. */
  async relaunch(): Promise<void> {
    if (this.running) throw new Error('relaunch: the engine is still running');
    await this.launch();
  }

  /** Stops the engine (if running) and deletes the temporary folder. */
  async dispose(): Promise<void> {
    await this.stop();
    rmSync(this.root, { recursive: true, force: true });
  }

  private live(): RuntimeFile {
    if (this.runtime === null) throw new Error('the engine is not running');
    return this.runtime;
  }

  private appendLog(text: string): void {
    this.logText += text;
    if (this.logText.length > LOG_LIMIT) this.logText = this.logText.slice(this.logText.length - LOG_LIMIT);
  }

  private async launch(): Promise<void> {
    this.launches++;
    const args = ['studio', '--port', String(this.fixedPort), '--studio-dir', STUDIO_DIST];
    if (this.projectDir !== null) args.push('--project', this.projectDir);
    if (this.opts.arm) args.push('--arm');
    if (this.opts.sessionKeepS !== undefined) args.push('--session-keep-s', String(this.opts.sessionKeepS));
    if (this.opts.gpu !== undefined) args.push('--gpu', this.opts.gpu);
    this.appendLog(`\n[e2e] launch ${String(this.launches)}: ${ENGINE_BIN} ${args.join(' ')}\n`);
    const proc = spawn(ENGINE_BIN, args, { cwd: this.root, env: this.env, stdio: ['ignore', 'pipe', 'pipe'] });
    this.proc = proc;
    this.exited = new Promise<EngineExit>((resolve) => {
      proc.once('exit', (code, signal) => {
        this.appendLog(`\n[e2e] engine exited: code ${String(code)}, signal ${String(signal)}\n`);
        resolve({ code, signal });
      });
    });
    const onData = (chunk: Buffer): void => {
      this.appendLog(chunk.toString('utf8'));
    };
    proc.stdout.on('data', onData);
    proc.stderr.on('data', onData);
    const spawnError = new Promise<never>((_, reject) => {
      proc.once('error', (err) => {
        reject(new Error(`cannot start ${ENGINE_BIN}: ${err.message}`));
      });
    });
    this.runtime = await Promise.race([this.discover(proc), spawnError]);
    // Relaunches keep the port, so a reconnecting Studio finds the engine where it was.
    this.fixedPort = this.runtime.port;
    await this.waitHealthy();
    await this.waitRendering();
  }

  /** Polls the runtime directory for the file this process wrote. */
  private async discover(proc: ChildProcess): Promise<RuntimeFile> {
    const dir = join(this.root, 'run', 'luxgraph');
    const deadline = Date.now() + START_TIMEOUT_MS;
    while (Date.now() < deadline) {
      if (proc.exitCode !== null || proc.signalCode !== null) {
        throw new Error(`the engine exited before serving\n${this.logText}`);
      }
      if (existsSync(dir)) {
        for (const name of readdirSync(dir)) {
          if (!/^engine-\d+\.json$/.test(name)) continue;
          const file = parseRuntimeFile(readFileSync(join(dir, name), 'utf8'));
          if (file !== null && file.pid === proc.pid) return file;
        }
      }
      await sleep(50);
    }
    throw new Error(
      `no runtime file from pid ${String(proc.pid)} within ${String(START_TIMEOUT_MS)} ms\n${this.logText}`,
    );
  }

  private async waitHealthy(): Promise<void> {
    const deadline = Date.now() + START_TIMEOUT_MS;
    let last = '';
    while (Date.now() < deadline) {
      try {
        const res = await fetch(`${this.url}api/v1/health`, { headers: { Accept: 'application/json' } });
        if (res.ok && (res.headers.get('content-type') ?? '').includes('json')) return;
        last = `HTTP ${String(res.status)}`;
      } catch (err) {
        last = err instanceof Error ? err.message : String(err);
      }
      await sleep(100);
    }
    throw new Error(`the engine never answered /api/v1/health (${last})\n${this.logText}`);
  }

  /**
   * Waits until the render loop runs steadily: {@link SETTLED_FRAMES} master frames in a row
   * while `sys.status` reports no render stall. A booting engine can stall Render for a second
   * (first GPU pipelines on a software adapter), and the Studio shows that as a banner over the
   * workspace; tests start once boot is over, like a user who opens the app after it is up, so a
   * transient boot banner does not move controls under a gesture.
   */
  private async waitRendering(): Promise<void> {
    const probe = await EngineProbe.connect(this);
    try {
      const deadline = Date.now() + START_TIMEOUT_MS;
      let base: number | null = null;
      let last = 'no status yet';
      while (Date.now() < deadline) {
        const status = await probe.status();
        if (status['render_stalled'] === true) {
          base = null;
          last = 'render stalled';
        } else {
          base ??= probe.frames;
          if (probe.frames - base >= SETTLED_FRAMES) return;
          last = `${String(probe.frames - base)} of ${String(SETTLED_FRAMES)} frames since the last stall`;
        }
        await sleep(50);
      }
      throw new Error(`the engine never rendered steadily (${last})\n${this.logText}`);
    } finally {
      probe.close();
    }
  }
}
