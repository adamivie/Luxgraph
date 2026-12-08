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
/**
 * Default PNG size: enough to see which parts of the show are lit. lux-recv draws each LED as a
 * dot in layout order, so where LEDs are closer than a PNG pixel a later dark LED paints over a
 * lit neighbour; tests that check single LEDs use {@link LED_PNG_SIZE}.
 */
const PNG_SIZE = 96;
/** PNG size at which every First Light LED keeps a PNG pixel of its own (roofline: ~1.6 px apart). */
export const LED_PNG_SIZE = 512;

export interface ReceivedFrame {
  /** 1-based frame number lux-recv assigned. */
  readonly n: number;
  /** Sum of every RGB byte of the PNG (black background, so 0 = all LEDs dark). */
  readonly sum: number;
  /** PNG pixels with any lit channel (a single LED covers a few of them). */
  readonly lit: number;
  /** Mean x of the lit PNG pixels, 0 (left) … 1 (right); null when nothing is lit. */
  readonly litX: number | null;
  /** Sums of the red, green and blue bytes of the PNG (`r + g + b === sum`). */
  readonly rgb: readonly [number, number, number];
}

export class LuxRecv {
  private readonly proc: ChildProcess;
  private readonly dir: string;
  /** Square PNG size in pixels. */
  readonly size: number;
  private output = '';
  private exitCode: number | null = null;

  private constructor(proc: ChildProcess, dir: string, size: number) {
    this.proc = proc;
    this.dir = dir;
    this.size = size;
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
  static async start(engine: EngineProcess, size = PNG_SIZE): Promise<LuxRecv> {
    const base = join(engine.root, 'lux-recv');
    const frames = join(base, 'frames');
    mkdirSync(frames, { recursive: true });
    const layout = join(base, 'layout.json');
    await run(ENGINE_BIN, ['validate', '--project', engine.project, '--export-layout', layout], {
      env: { ...process.env, NO_COLOR: '1' },
    });
    const proc = spawn(RECV_BIN, ['--layout', layout, '--png', frames, '--size', String(size)], {
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    const recv = new LuxRecv(proc, frames, size);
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
        if (img.width !== this.size || img.height !== this.size) throw new Error('unexpected PNG size');
        let sum = 0;
        let lit = 0;
        let xs = 0;
        const channels: [number, number, number] = [0, 0, 0];
        for (let px = 0; px < img.width * img.height; px++) {
          const r = img.rgb[px * 3] ?? 0;
          const g = img.rgb[px * 3 + 1] ?? 0;
          const b = img.rgb[px * 3 + 2] ?? 0;
          sum += r + g + b;
          channels[0] += r;
          channels[1] += g;
          channels[2] += b;
          if (r + g + b > 0) {
            lit++;
            xs += (px % img.width) / (img.width - 1);
          }
        }
        return { n: f.n, sum, lit, litX: lit === 0 ? null : xs / lit, rgb: channels };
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
