/**
 * The real engine for the `live` GPU perf scenario (docs/dev/PERF.md §4):
 * `lux-engine bench --serve --rig N` renders a generated show-scale rig at
 * 60 Hz on the GPU, serves the API and this Studio build on loopback, and
 * measures its own Render ticks and held GPU frames while the 3D preview
 * streams from it. The engine and the browser share the machine and its GPU,
 * as the app does.
 *
 * The bench speaks on stdout in `LUX-BENCH {json}` lines: `serving` (URLs, a
 * viewer token, the pixel count), `measuring` (its window starts: the spec
 * measures the browser over the same seconds) and `done`. Its JSON report is
 * read after it exits.
 */

import { type ChildProcess, spawn } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

/** Repository root. */
const REPO = fileURLToPath(new URL('../../../..', import.meta.url));
/** The engine binary: `LUX_ENGINE_BIN`, else the workspace release build. */
export const ENGINE_BIN = envPath('LUX_ENGINE_BIN') ?? join(REPO, 'target/release/lux-engine');
/** The Studio build the engine serves (built by the Playwright web-server step). */
export const STUDIO_DIST = join(REPO, 'apps/studio/dist');

function envPath(name: string): string | undefined {
  const v = process.env[name];
  return v === undefined || v === '' ? undefined : v;
}

/** One bench check (`lux-engine bench` JSON). */
export interface BenchCheck {
  readonly name: string;
  readonly value: string;
  readonly limit: string;
  readonly pass: boolean;
}

/** The parts of a bench scenario report the spec reads (`luxgraph/bench@1`). */
export interface BenchScenario {
  readonly name: string;
  readonly class: string;
  readonly adapter: { readonly name: string; readonly backend: string } | null;
  readonly show: { readonly pixels: number; readonly gpu_diagnostics: readonly string[] };
  readonly measured: {
    readonly deadlines: number;
    readonly ticks: number;
    readonly missed: number;
    readonly held: number;
    readonly gpu_behind: number;
    readonly fresh_fps: number;
    readonly tick_ms: { readonly p50: number; readonly p95: number; readonly p99: number; readonly max: number };
    readonly color_ms: { readonly p50: number; readonly p99: number };
    readonly gpu_done_age: readonly number[];
  };
  readonly checks: readonly BenchCheck[];
  readonly pass: boolean;
}

export interface BenchReport {
  readonly scenarios: readonly BenchScenario[];
  readonly require_adapter: readonly string[];
  readonly pass: boolean;
}

export interface BenchServe {
  /** The Studio's origin on the engine: `http://127.0.0.1:<port>/`. */
  readonly url: string;
  /** The API WebSocket: `ws://127.0.0.1:<port>/ws`. */
  readonly ws: string;
  /** A viewer token minted by the bench for this run. */
  readonly token: string;
  readonly pixels: number;
  /** Resolves when the bench's measured window starts. */
  readonly measuring: Promise<void>;
  /** Resolves with the exit code once the bench has exited. */
  readonly exited: Promise<number | null>;
  /** The JSON report (after exit). */
  report(): BenchReport;
  /** The Markdown summary (after exit). */
  markdown(): string;
  /** The engine's stderr (diagnostics on failure). */
  log(): string;
  /** Kills the bench if it still runs and removes its files. */
  close(): Promise<void>;
}

export interface BenchServeOptions {
  /** Rig pixels (`--rig`). */
  readonly rig: number;
  readonly seconds: number;
  readonly warmupS: number;
  /** Adapter classes the engine must get (`--require-adapter`). */
  readonly requireAdapter: readonly string[];
}

const LOG_LIMIT = 256 * 1024;

/** Starts the bench and resolves once it serves. */
export async function startBenchServe(opts: BenchServeOptions): Promise<BenchServe> {
  const missing: string[] = [];
  if (!existsSync(ENGINE_BIN))
    missing.push(`engine binary ${ENGINE_BIN} (cargo build --release -p lux-engine, or LUX_ENGINE_BIN)`);
  if (!existsSync(join(STUDIO_DIST, 'index.html'))) missing.push(`Studio build ${STUDIO_DIST} (pnpm build)`);
  if (missing.length > 0) throw new Error(`The live GPU perf scenario needs:\n  ${missing.join('\n  ')}`);

  const root = mkdtempSync(join(tmpdir(), 'lux-bench-serve-'));
  const json = join(root, 'bench.json');
  const md = join(root, 'bench.md');
  const args = [
    '--log',
    'info',
    'bench',
    '--rig',
    String(opts.rig),
    '--seconds',
    String(opts.seconds),
    '--warmup',
    String(opts.warmupS),
    ...opts.requireAdapter.flatMap((c) => ['--require-adapter', c]),
    '--serve',
    '--studio-dir',
    STUDIO_DIST,
    '--json',
    json,
    '--markdown',
    md,
  ];
  const env: Record<string, string> = {};
  for (const [k, v] of Object.entries(process.env)) if (v !== undefined) env[k] = v;
  env['TMPDIR'] = root;
  env['NO_COLOR'] = '1';
  // `--rig-content` defaults to `examples/neon-garden`, relative to the repository root.
  const proc: ChildProcess = spawn(ENGINE_BIN, args, { cwd: REPO, env, stdio: ['ignore', 'pipe', 'pipe'] });
  let stderr = '';
  proc.stderr?.setEncoding('utf8');
  proc.stderr?.on('data', (s: string) => {
    stderr = (stderr + s).slice(-LOG_LIMIT);
  });
  const exited = new Promise<number | null>((resolve) => {
    proc.once('exit', (code) => {
      resolve(code);
    });
  });
  let onServing: (ev: Record<string, unknown>) => void = () => undefined;
  let onMeasuring: () => void = () => undefined;
  const serving = new Promise<Record<string, unknown>>((resolve) => {
    onServing = resolve;
  });
  const measuring = new Promise<void>((resolve) => {
    onMeasuring = resolve;
  });
  let pending = '';
  proc.stdout?.setEncoding('utf8');
  proc.stdout?.on('data', (s: string) => {
    pending += s;
    let nl = pending.indexOf('\n');
    while (nl >= 0) {
      const line = pending.slice(0, nl).trim();
      pending = pending.slice(nl + 1);
      nl = pending.indexOf('\n');
      if (!line.startsWith('LUX-BENCH ')) continue;
      const ev = JSON.parse(line.slice('LUX-BENCH '.length)) as Record<string, unknown>;
      if (ev['event'] === 'serving') onServing(ev);
      else if (ev['event'] === 'measuring') onMeasuring();
    }
  });
  const close = async (): Promise<void> => {
    if (proc.exitCode === null && proc.signalCode === null) {
      proc.kill('SIGTERM');
      const killed = await Promise.race([exited.then(() => true), sleep(15_000).then(() => false)]);
      if (!killed) proc.kill('SIGKILL');
    }
    rmSync(root, { recursive: true, force: true });
  };
  const first = await Promise.race([serving, exited.then((code) => ({ exitedEarly: code }))]);
  if ('exitedEarly' in first) {
    await close();
    throw new Error(`lux-engine bench exited (${String(first.exitedEarly)}) before serving:\n${stderr}`);
  }
  const str = (k: string): string => {
    const v = first[k];
    if (typeof v !== 'string') throw new Error(`bench 'serving' event without ${k}`);
    return v;
  };
  return {
    url: str('url'),
    ws: str('ws'),
    token: str('token'),
    pixels: Number(first['pixels']),
    measuring,
    exited,
    report: () => JSON.parse(readFileSync(json, 'utf8')) as BenchReport,
    markdown: () => (existsSync(md) ? readFileSync(md, 'utf8') : ''),
    log: () => stderr,
    close,
  };
}

const sleep = (ms: number): Promise<void> =>
  new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
