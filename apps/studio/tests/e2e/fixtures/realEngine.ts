/**
 * The real engine for e2e tests: `lux-engine studio --port 0` from the
 * workspace build (`cargo build -p lux-engine`), serving the Studio build
 * (`apps/studio/dist`, built by the Playwright web server step) on its own
 * origin, with every per-user directory redirected into a temporary folder so
 * runs never touch the user's projects, tokens or runtime files.
 *
 * The bundled `examples/first-light` project is seeded into the temporary data
 * directory on start (07 §2.3 "one command"). A small Node-side observer
 * client (owner token from the runtime file, 01 §2.3) reads the engine's raw
 * pixel output so tests can check that the LEDs follow the faders.
 */

import { type ChildProcess, spawn } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

import WebSocket from 'ws';

const REPO = fileURLToPath(new URL('../../../../..', import.meta.url));

/** The engine binary: `LUX_ENGINE_BIN`, else the workspace debug build. */
export const ENGINE_BIN = process.env['LUX_ENGINE_BIN'] ?? join(REPO, 'target/debug/lux-engine');

export interface RealEngine {
  /** `http://127.0.0.1:<port>/`. */
  readonly url: string;
  readonly port: number;
  /** The open project's directory. */
  readonly project: string;
  /** The owner token (runtime file), for the observer client. */
  readonly ownerToken: () => string;
  /** stderr so far (for failure messages). */
  readonly log: () => string;
  readonly stop: () => Promise<void>;
}

function waitForLine(proc: ChildProcess, re: RegExp, timeoutMs: number, log: () => string): Promise<RegExpExecArray> {
  return new Promise((resolve, reject) => {
    let out = '';
    const timer = setTimeout(() => {
      reject(new Error(`engine did not print ${String(re)} within ${String(timeoutMs)} ms\n${out}\n${log()}`));
    }, timeoutMs);
    proc.stdout?.on('data', (chunk: Buffer) => {
      out += chunk.toString('utf8');
      const m = re.exec(out);
      if (m !== null) {
        clearTimeout(timer);
        resolve(m);
      }
    });
    proc.once('exit', (code) => {
      clearTimeout(timer);
      reject(new Error(`engine exited (${String(code)}) before announcing\n${out}\n${log()}`));
    });
  });
}

export async function startRealEngine(): Promise<RealEngine> {
  const dir = mkdtempSync(join(tmpdir(), 'lux-e2e-'));
  const env: Record<string, string> = {};
  for (const [k, v] of Object.entries(process.env)) if (v !== undefined) env[k] = v;
  for (const sub of ['run', 'data', 'config', 'state', 'cache']) mkdirSync(join(dir, sub), { mode: 0o700 });
  Object.assign(env, {
    XDG_RUNTIME_DIR: join(dir, 'run'),
    XDG_DATA_HOME: join(dir, 'data'),
    XDG_CONFIG_HOME: join(dir, 'config'),
    XDG_STATE_HOME: join(dir, 'state'),
    XDG_CACHE_HOME: join(dir, 'cache'),
    LUXGRAPH_DATA_DIR: join(dir, 'data', 'luxgraph'),
    RUST_LOG: 'warn',
  });
  const proc = spawn(ENGINE_BIN, ['studio', '--port', '0'], { cwd: REPO, env, stdio: ['ignore', 'pipe', 'pipe'] });
  let stderr = '';
  proc.stderr.on('data', (chunk: Buffer) => {
    stderr += chunk.toString('utf8');
  });
  const log = (): string => stderr;
  const m = await waitForLine(proc, /Open:\s+(http:\/\/127\.0\.0\.1:(\d+)\/)\S*\s+Project:\s+(\S[^\n]*)/, 60_000, log);
  const url = m[1] ?? '';
  const port = Number(m[2]);
  const project = (m[3] ?? '').trim();
  return {
    url,
    port,
    project,
    ownerToken: () => {
      const file: unknown = JSON.parse(
        readFileSync(join(dir, 'run', 'luxgraph', `engine-${String(port)}.json`), 'utf8'),
      );
      const token = typeof file === 'object' && file !== null ? (file as { token?: unknown }).token : undefined;
      if (typeof token !== 'string') throw new Error('runtime file has no token');
      return token;
    },
    log,
    stop: () =>
      new Promise<void>((resolve) => {
        const done = (): void => {
          rmSync(dir, { recursive: true, force: true });
          resolve();
        };
        if (proc.exitCode !== null) {
          done();
          return;
        }
        const kill = setTimeout(() => proc.kill('SIGKILL'), 10_000);
        proc.once('exit', () => {
          clearTimeout(kill);
          done();
        });
        proc.kill('SIGTERM');
      }),
  };
}

export const engineAvailable = (): boolean => existsSync(ENGINE_BIN);

/** A raw rgb8 master-tap pixel stream, read by a second (script) client of the engine. */
export interface PixelObserver {
  /** Sum of all channel bytes of the latest frame, or null before the first one. */
  readonly brightness: () => number | null;
  /** Number of frames received. */
  readonly frames: () => number;
  readonly close: () => void;
}

export async function observePixels(engine: RealEngine): Promise<PixelObserver> {
  const ws = new WebSocket(`ws://127.0.0.1:${String(engine.port)}/ws`, 'luxgraph.v1', {
    headers: { Origin: `http://127.0.0.1:${String(engine.port)}` },
  });
  let nextId = 1;
  const pending = new Map<number, (msg: { result?: unknown; error?: unknown }) => void>();
  let latest: number | null = null;
  let frames = 0;
  ws.on('message', (data: Buffer, isBinary: boolean) => {
    if (isBinary) {
      // LXB1: 32-byte header (kind at 4), payload: 12-byte pixels sub-header + rgb8 bytes (raw encoding).
      if (data.length < 44 || data[4] !== 1) return;
      let sum = 0;
      for (let i = 44; i < data.length; i++) sum += data[i] ?? 0;
      latest = sum;
      frames++;
      return;
    }
    const msg = JSON.parse(data.toString('utf8')) as { id?: number; result?: unknown; error?: unknown };
    if (typeof msg.id === 'number') pending.get(msg.id)?.(msg);
  });
  await new Promise<void>((resolve, reject) => {
    ws.once('open', () => {
      resolve();
    });
    ws.once('error', reject);
  });
  const call = (method: string, params: unknown): Promise<unknown> =>
    new Promise((resolve, reject) => {
      const id = nextId++;
      pending.set(id, (msg) => {
        pending.delete(id);
        if (msg.error !== undefined) reject(new Error(`${method}: ${JSON.stringify(msg.error)}`));
        else resolve(msg.result);
      });
      ws.send(JSON.stringify({ jsonrpc: '2.0', id, method, params }));
    });
  await call('session.hello', {
    protocol: { major: 1, minor: 0 },
    client: { name: 'e2e-observer', version: '0', kind: 'script' },
    auth: { token: engine.ownerToken() },
    features: ['binary.v1'],
  });
  await call('stream.open', {
    kind: 'pixels',
    rate_hz: 20,
    params: { tap: 'master', format: 'rgb8', encoding: 'raw' },
  });
  return {
    brightness: () => latest,
    frames: () => frames,
    close: () => {
      ws.close();
    },
  };
}
