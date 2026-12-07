/**
 * `tools/lux-recv`, the virtual receiver (RUNNING.md §3), listening for the
 * engine's real UDP output (sACN 5568, Art-Net 6454, DDP 4048 on loopback) and
 * writing a spatial PNG of every completed frame. Tests read the newest PNG to
 * check what actually went out on the wire after the Studio armed the outputs.
 *
 * The layout comes from `lux-engine validate --export-layout` on the same
 * project. The receiver binds fixed ports, so the `real` project runs one test
 * at a time.
 */

import { type ChildProcess, execFile, spawn } from 'node:child_process';
import { mkdirSync, readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { promisify } from 'node:util';

import { ENGINE_BIN, type EngineProcess, RECV_BIN } from './engine';
import { decodePng } from './png';

const run = promisify(execFile);
const PNG_SIZE = 96;

export interface ReceivedFrame {
  /** 1-based frame number lux-recv assigned. */
  readonly n: number;
  /** Sum of every RGB byte of the PNG (black background, so 0 = all LEDs dark). */
  readonly sum: number;
}

export class LuxRecv {
  private readonly proc: ChildProcess;
  private readonly dir: string;
  private output = '';
  private exitCode: number | null = null;

  private constructor(proc: ChildProcess, dir: string) {
    this.proc = proc;
    this.dir = dir;
    const onData = (chunk: Buffer): void => {
      this.output += chunk.toString('utf8');
    };
    proc.stdout?.on('data', onData);
    proc.stderr?.on('data', onData);
    proc.once('exit', (code) => {
      this.exitCode = code ?? -1;
    });
  }

  /** Exports the project's receiver layout and starts listening; resolves once every socket is bound. */
  static async start(engine: EngineProcess): Promise<LuxRecv> {
    const base = join(engine.root, 'lux-recv');
    const frames = join(base, 'frames');
    mkdirSync(frames, { recursive: true });
    const layout = join(base, 'layout.json');
    await run(ENGINE_BIN, ['validate', '--project', engine.project, '--export-layout', layout], {
      env: { ...process.env, NO_COLOR: '1' },
    });
    const proc = spawn(RECV_BIN, ['--layout', layout, '--png', frames, '--size', String(PNG_SIZE)], {
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    const recv = new LuxRecv(proc, frames);
    const deadline = Date.now() + 15_000;
    // One "listening for <proto>" line per protocol in the layout (sACN, Art-Net, DDP).
    while ((recv.output.match(/listening for /g) ?? []).length < 3) {
      if (recv.exitCode !== null) throw new Error(`lux-recv exited (${String(recv.exitCode)}):\n${recv.output}`);
      if (Date.now() > deadline) throw new Error(`lux-recv did not bind its sockets:\n${recv.output}`);
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
    return recv;
  }

  /** Number of completed frames received so far. */
  frames(): number {
    return this.frameFiles().length;
  }

  /**
   * The newest completely written frame (the newest file may still be being
   * written, so a frame that does not decode falls back to the one before).
   */
  latest(): ReceivedFrame | null {
    const files = this.frameFiles();
    for (let i = files.length - 1; i >= Math.max(0, files.length - 3); i--) {
      const f = files[i];
      if (f === undefined) continue;
      try {
        const img = decodePng(readFileSync(join(this.dir, f.name)));
        if (img.width !== PNG_SIZE || img.height !== PNG_SIZE) throw new Error('unexpected PNG size');
        let sum = 0;
        for (const b of img.rgb) sum += b;
        return { n: f.n, sum };
      } catch {
        // Still being written: use the previous frame.
      }
    }
    return null;
  }

  /** stdout + stderr so far. */
  log(): string {
    return this.output;
  }

  async stop(): Promise<void> {
    if (this.exitCode !== null) return;
    const exited = new Promise<void>((resolve) => {
      this.proc.once('exit', () => {
        resolve();
      });
    });
    this.proc.kill('SIGTERM');
    await exited;
  }

  private frameFiles(): { readonly name: string; readonly n: number }[] {
    return readdirSync(this.dir)
      .map((name) => ({ name, m: /^frame_(\d+)\.png$/.exec(name) }))
      .filter((f): f is { name: string; m: RegExpExecArray } => f.m !== null)
      .map((f) => ({ name: f.name, n: Number(f.m[1]) }))
      .sort((a, b) => a.n - b.n);
  }
}
