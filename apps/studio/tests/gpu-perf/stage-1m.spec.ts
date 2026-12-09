/**
 * GPU perf of the 3D preview (docs/dev/PERF.md; M1c exit "3D preview holds
 * 60 fps with a 1 M-pixel stream"): the `/__perf/stage` harness mounts the
 * real viewport worker and receives 1 M pixels of a synthetic stage at 60 Hz
 * as LXB1 frames (rgb565, delta + LZ4) from the WebSocket fixture through the
 * app's real path (net worker → decode worker → viewport worker), as in
 * `tests/e2e/perf.spec.ts`. Two scenarios:
 *
 * - `stream`: the viewport draws when a new frame arrives (what an operator
 *   watching the preview sees);
 * - `orbit`: the camera orbits continuously as well, so the viewport draws on
 *   every display frame (the renderer's own rate at 1 M pixels, independent of
 *   the stream's delivery jitter).
 *
 * Each scenario warms up, then measures for `LUX_GPU_PERF_SECONDS` (20 s) and
 * writes JSON + Markdown to `LUX_GPU_PERF_OUT` (`test-results/gpu-perf`): the
 * browser, the WebGL renderer string, the WebGPU adapter, the viewport
 * backend, the display rate, the draw-to-draw interval distribution, decoded
 * frames per second, main-thread lag and the viewport's own timings.
 *
 * Two groups of checks (docs/dev/PERF.md §2 explains why):
 *
 * - **App** (blocking on a hardware GPU — the renderer string is not
 *   SwiftShader, llvmpipe, WARP or "software"): what LuxGraph itself spends
 *   per frame, against the 16.7 ms frame of 60 Hz. Viewport frame work (the
 *   worker's rAF callback that uploads and draws) p95 ≤ 8.3 ms and p99 ≤
 *   16.7 ms; GPU time per frame (EXT_disjoint_timer_query_webgl2 / WebGPU
 *   timestamps) p95 ≤ 12.5 ms and p99 ≤ 16.7 ms; decode → draw (decode start
 *   → arrival in the viewport + the callback that draws it, the wait for the
 *   display's next frame excluded) p95 and p99 ≤ 16.7 ms; main-thread lag
 *   p95 ≤ 12 ms (07 §23.2); decode ≤ 8 ms and colour upload ≤ 4 ms per frame;
 *   ≥ 55 frames/s decoded.
 * - **Presentation** (depends on the display the browser presents to): the
 *   idle-page display refresh (≥ 59 Hz, vsync-count fit over 10 s), the
 *   orbit's draw rate (≥ 57 fps, intervals p95 ≤ 20 ms) and the stream's
 *   arrival → draw latency (p95 ≤ 1.25 and p99 ≤ 2 display periods; ≤ 1 % of
 *   frames dropped after waiting > 1.25 periods). Always measured and
 *   reported; blocking only with `LUX_GPU_PERF_PRESENTATION=gate`, for runs on
 *   a display that can present 60 Hz (a hardware runner, or the reference
 *   laptop). Otherwise reported as environment-capped and marked skipped,
 *   never passed.
 *
 * Under a software renderer only the path is checked (1 M points, frames
 * decoded, no decode errors) and the numbers are reported.
 * `LUX_GPU_PERF_REQUIRE_HARDWARE=1` fails a run whose renderer is software
 * (CI on GPU runners); a virtualised GPU is accepted and reported as `virtual`.
 */

import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

import { expect, type Page, test } from '@playwright/test';

import { type PerfStreamServer, startPerfStreamServer } from '../e2e/fixtures/perfStreamServer';
import { type BenchScenario, type BenchServe, startBenchServe } from './benchServe';

const PIXELS = 1_000_000;
const TARGET_FPS = 60;

interface PerfWindow {
  readonly __luxgraphProbe?: (probe: 'vertex' | null) => void;
  readonly __luxgraphPerf?: {
    readonly pixels: number;
    readonly framesSent: number;
    readonly samples: readonly number[];
    readonly intervals: readonly number[];
    readonly framesReceived: number;
    readonly presentLatencies: readonly number[];
    readonly supersededAges: readonly number[];
    readonly frameWork: readonly number[];
    readonly gpuFrames: readonly number[];
    readonly decodeToDraw: readonly number[];
    readonly gpuPhases: {
      readonly bulbs: readonly number[];
      readonly bloom: readonly number[];
      readonly composite: readonly number[];
    };
    readonly bulbDraws: {
      readonly points: number;
      readonly quads: number;
      readonly attrPos: number;
      readonly attrCol: number;
    };
    readonly backend: string | null;
    readonly stats: {
      readonly fps: number;
      readonly points: number;
      readonly uploadMs: number;
      readonly cpuMs: number;
      readonly gpuMs: number | null;
      readonly framesDropped: number;
    } | null;
    readonly source: 'local' | 'engine';
    readonly decode: {
      readonly fps: readonly number[];
      readonly decodeMs: number;
      readonly framesDecoded: number;
      readonly keyframeRequests: number;
      readonly decodeErrors: number;
    } | null;
  };
}

interface GpuInfo {
  readonly webglVendor: string;
  readonly webglRenderer: string;
  readonly webgpu: {
    readonly available: boolean;
    readonly vendor: string;
    readonly architecture: string;
    readonly device: string;
    readonly description: string;
    readonly isFallbackAdapter: boolean;
  } | null;
  readonly userAgent: string;
  readonly devicePixelRatio: number;
}

interface Dist {
  readonly n: number;
  readonly mean: number;
  readonly p50: number;
  readonly p95: number;
  readonly p99: number;
  readonly max: number;
}

interface Check {
  readonly name: string;
  readonly value: string;
  readonly limit: string;
  readonly pass: boolean;
}

/** The 60 Hz frame the app budgets are set against. */
const FRAME_MS = 1000 / 60;

function envNumber(name: string, fallback: number): number {
  const raw = process.env[name];
  const n = raw === undefined ? Number.NaN : Number(raw);
  return Number.isFinite(n) && n > 0 ? n : fallback;
}

/** Nearest-rank percentiles, as in `lux-engine bench`. */
function dist(values: readonly number[]): Dist {
  if (values.length === 0) return { n: 0, mean: 0, p50: 0, p95: 0, p99: 0, max: 0 };
  const v = [...values].sort((a, b) => a - b);
  const rank = (p: number): number => v[Math.min(v.length, Math.max(1, Math.ceil(p * v.length))) - 1] ?? 0;
  return {
    n: v.length,
    mean: v.reduce((a, b) => a + b, 0) / v.length,
    p50: rank(0.5),
    p95: rank(0.95),
    p99: rank(0.99),
    max: v[v.length - 1] ?? 0,
  };
}

function isSoftware(info: GpuInfo): boolean {
  const s = `${info.webglRenderer} ${info.webglVendor}`;
  return info.webglRenderer === '' || /swiftshader|llvmpipe|lavapipe|softpipe|software|warp|basic render/i.test(s);
}

/**
 * The renderer's class, as the engine bench names adapters (`GpuContext::is_virtual`): a GPU
 * behind a hypervisor (the macOS runner's "Apple Paravirtual device", virgl, VMware SVGA,
 * Parallels) is a real GPU but not dedicated hardware, and the report says so.
 */
type GpuClass = 'software' | 'virtual' | 'hardware';

function gpuClass(info: GpuInfo): GpuClass {
  if (isSoftware(info)) return 'software';
  const s = `${info.webglRenderer} ${info.webglVendor}`;
  return /paravirtual|virgl|virtio|vmware|svga|parallels/i.test(s) ? 'virtual' : 'hardware';
}

async function gpuInfo(page: Page): Promise<GpuInfo> {
  return page.evaluate(async () => {
    const gl: WebGL2RenderingContext | null = document.createElement('canvas').getContext('webgl2');
    const ext: WEBGL_debug_renderer_info | null = gl === null ? null : gl.getExtension('WEBGL_debug_renderer_info');
    const webglVendor = gl === null || ext === null ? '' : String(gl.getParameter(ext.UNMASKED_VENDOR_WEBGL));
    const webglRenderer = gl === null || ext === null ? '' : String(gl.getParameter(ext.UNMASKED_RENDERER_WEBGL));
    interface AdapterLike {
      readonly info?: { vendor?: string; architecture?: string; device?: string; description?: string };
      readonly isFallbackAdapter?: boolean;
    }
    const gpu = (navigator as { gpu?: { requestAdapter(): Promise<AdapterLike | null> } }).gpu;
    let webgpu: GpuInfo['webgpu'] = null;
    if (gpu !== undefined) {
      const adapter = await gpu.requestAdapter().catch(() => null);
      webgpu =
        adapter === null
          ? { available: false, vendor: '', architecture: '', device: '', description: '', isFallbackAdapter: false }
          : {
              available: true,
              vendor: adapter.info?.vendor ?? '',
              architecture: adapter.info?.architecture ?? '',
              device: adapter.info?.device ?? '',
              description: adapter.info?.description ?? '',
              isFallbackAdapter: adapter.isFallbackAdapter ?? false,
            };
    }
    return { webglVendor, webglRenderer, webgpu, userAgent: navigator.userAgent, devicePixelRatio };
  });
}

interface DisplayRate {
  /**
   * The refresh rate: 1000 / the vsync period fitted over the whole window (each interval
   * counted as the whole number of vsyncs it spans, seeded by the median interval; the period
   * is the total time over the total vsync count).
   */
  readonly hz: number;
  readonly periodMs: number;
  /** 1000 / the median interval (coarse: `performance.now()` is rounded to about 100 µs). */
  readonly medianHz: number;
  /** Intervals spanning two or more vsyncs (frames the page's rAF did not get). */
  readonly missedFraction: number;
  /** |interval − its vsync count × period|, ms: timestamp jitter, not missed frames. */
  readonly jitterMs: Dist;
  readonly intervals: Dist;
}

/**
 * The display refresh seen by main-thread rAF over `ms`. A mean is pulled down by the frames
 * the page misses (a hosted runner's compositor drops some), and the median alone reads
 * 16.7 or 17.1 ms on a 60 Hz display because `performance.now()` is coarsened and jittered.
 * So each interval is assigned the whole number of vsyncs it spans (rounded against the
 * median), and the period is the total time over the total count: over 10 s the rounding of
 * individual timestamps averages out, and missed frames count as the vsyncs they spanned.
 * Missed frames and jitter are reported separately.
 */
async function displayHz(page: Page, ms: number): Promise<DisplayRate> {
  const intervals = await page.evaluate(
    (dur) =>
      new Promise<number[]>((resolve) => {
        const out: number[] = [];
        let last = -1;
        const start = performance.now();
        const step = (t: number): void => {
          if (last >= 0) out.push(t - last);
          last = t;
          if (t - start < dur) requestAnimationFrame(step);
          else resolve(out);
        };
        requestAnimationFrame(step);
      }),
    ms,
  );
  const d = dist(intervals);
  const vsyncs = intervals.map((x) => (d.p50 > 0 ? Math.max(1, Math.round(x / d.p50)) : 1));
  const count = vsyncs.reduce((a, b) => a + b, 0);
  const total = intervals.reduce((a, b) => a + b, 0);
  const periodMs = count > 0 ? total / count : 0;
  return {
    hz: periodMs > 0 ? 1000 / periodMs : 0,
    periodMs,
    medianHz: d.p50 > 0 ? 1000 / d.p50 : 0,
    missedFraction: intervals.length > 0 ? vsyncs.filter((k) => k > 1).length / intervals.length : 0,
    jitterMs: dist(intervals.map((x, i) => Math.abs(x - (vsyncs[i] ?? 1) * periodMs))),
    intervals: d,
  };
}

/** Main-thread lag: how late a 16 ms timer fires over `ms` (07 §23.2), as in perf.spec.ts. */
async function mainThreadLag(page: Page, ms: number): Promise<Dist> {
  const lags = await page.evaluate(
    (dur) =>
      new Promise<number[]>((resolve) => {
        const out: number[] = [];
        const start = performance.now();
        let due = start + 16;
        const probe = (): void => {
          const now = performance.now();
          out.push(Math.max(0, now - due));
          if (now - start < dur) {
            due = now + 16;
            setTimeout(probe, 16);
          } else resolve(out);
        };
        setTimeout(probe, 16);
      }),
    ms,
  );
  return dist(lags);
}

async function report(page: Page): Promise<NonNullable<PerfWindow['__luxgraphPerf']>> {
  const r = await page.evaluate(() => (window as PerfWindow).__luxgraphPerf ?? null);
  if (r === null) throw new Error('the perf harness published no report');
  return r;
}

function outDir(): string {
  const dir = process.env['LUX_GPU_PERF_OUT'] ?? join('test-results', 'gpu-perf');
  mkdirSync(dir, { recursive: true });
  return dir;
}

/**
 * The scenarios. `stream` and `orbit` take the stream from the WebSocket fixture; `live` from
 * the real engine rendering a 1 M-pixel rig on the same machine and GPU (`lux-engine bench
 * --serve`), whose own Render-tick and held-frame budgets are judged over the same window.
 */
type Mode = 'stream' | 'orbit' | 'live';

/** `live`: the rig the engine renders (pixels). */
const LIVE_RIG = 1_000_000;

async function scenario(page: Page, browserVersion: string, mode: Mode): Promise<void> {
  const seconds = envNumber('LUX_GPU_PERF_SECONDS', 20);
  const warmupS = envNumber('LUX_GPU_PERF_WARMUP', 5);
  const requireHardware = process.env['LUX_GPU_PERF_REQUIRE_HARDWARE'] === '1';
  const gatePresentation = process.env['LUX_GPU_PERF_PRESENTATION'] === 'gate';
  const fixture: PerfStreamServer | null = mode === 'live' ? null : await startPerfStreamServer(PIXELS);
  let bench: BenchServe | null = null;
  try {
    // The display rate, measured on an idle page before the harness loads: under the 1 M-pixel
    // load the main thread's own rAF misses frames, which says nothing about the display. The
    // loaded main-thread rAF rate is recorded too (not judged).
    await page.setContent('<!doctype html><title>display</title>');
    const display = await displayHz(page, envNumber('LUX_GPU_PERF_DISPLAY_MS', 10_000));
    if (fixture !== null) {
      const q = `engine=${encodeURIComponent(fixture.url)}&token=perf${mode === 'orbit' ? '&orbit=1' : ''}`;
      await page.goto(`/__perf/stage?${q}`);
    } else {
      // The engine serves this Studio build on its own origin; its warm-up starts once the
      // page streams, so the browser's warm-up (shader compile, first keyframe) falls into it.
      bench = await startBenchServe({
        rig: LIVE_RIG,
        seconds,
        warmupS: Math.max(warmupS, 10),
        requireAdapter: requireHardware ? ['hardware', 'virtual'] : [],
      });
      const q = `engine=${encodeURIComponent(bench.ws)}&token=${encodeURIComponent(bench.token)}&pixels=${String(bench.pixels)}`;
      await page.goto(`${bench.url}__perf/stage?${q}`);
    }
    const readout = page.getByTestId('perf-readout');
    await expect(readout).toHaveAttribute('data-backend', /webgl2|webgpu/, { timeout: 60_000 });
    const info = await gpuInfo(page);
    const software = isSoftware(info);
    // Warm-up: shader compile, first uploads, the first keyframe.
    await expect
      .poll(async () => (await report(page)).samples.length, { timeout: 180_000 })
      .toBeGreaterThan(software ? 0 : 4);
    let loadedRaf: DisplayRate;
    if (bench === null) {
      await page.waitForTimeout(warmupS * 1000);
      loadedRaf = await displayHz(page, 2000);
    } else {
      // `live`: the loaded rAF rate during the engine's warm-up, then the browser is measured
      // inside the engine's window (it ends 1 s early: the engine stops at the window's end).
      loadedRaf = await displayHz(page, 2000);
      await withTimeout(bench.measuring, 240_000, 'the engine never started its measured window');
    }

    const before = await report(page);
    const wireBefore = fixture?.framesSent() ?? 0;
    const decodedBefore = before.decode?.framesDecoded ?? 0;
    const t0 = Date.now();
    // The main-thread probe runs for the whole measured window.
    const lag = await mainThreadLag(page, (seconds - (bench === null ? 0 : 1)) * 1000);
    const after = await report(page);
    const elapsedS = (Date.now() - t0) / 1000;
    const wireAfter = fixture?.framesSent() ?? 0;
    // `live`: the engine's own verdict over the same window.
    let engineScenario: BenchScenario | null = null;
    let engineRequirementHeld = true;
    if (bench !== null) {
      const code = await withTimeout(bench.exited, 120_000, 'the engine bench did not finish');
      const r = bench.report();
      engineScenario = r.scenarios[0] ?? null;
      engineRequirementHeld = r.scenarios.every(
        (sc) => r.require_adapter.length === 0 || r.require_adapter.includes(sc.class),
      );
      if (engineScenario === null)
        throw new Error(`the engine bench reported no scenario (exit ${String(code)}):\n${bench.log()}`);
    }

    // Draw intervals of the window: the report keeps the newest 8 192; the window adds to the end.
    const added = Math.max(0, after.intervals.length - before.intervals.length);
    const intervals = after.intervals.slice(after.intervals.length - added);
    const draws = dist(intervals);
    const drawSpanS = intervals.reduce((a, b) => a + b, 0) / 1000;
    const drawFps = drawSpanS > 0 ? intervals.length / drawSpanS : 0;
    // Present latency and superseded frames of the window (same bounded-tail rule).
    const tail = (a: readonly number[], b: readonly number[]): number[] =>
      b.slice(b.length - Math.max(0, b.length - a.length));
    const latency = dist(tail(before.presentLatencies, after.presentLatencies));
    const supersededAges = tail(before.supersededAges, after.supersededAges);
    const received = after.framesReceived - before.framesReceived;
    const period = display.periodMs;
    const lateSuperseded = supersededAges.filter((a) => a > 1.25 * period).length;
    const frameWork = dist(tail(before.frameWork, after.frameWork));
    const gpuFrame = dist(tail(before.gpuFrames, after.gpuFrames));
    const decodeToDraw = dist(tail(before.decodeToDraw, after.decodeToDraw));
    const gpuPhases = {
      bulbs: dist(tail(before.gpuPhases.bulbs, after.gpuPhases.bulbs)),
      bloom: dist(tail(before.gpuPhases.bloom, after.gpuPhases.bloom)),
      composite: dist(tail(before.gpuPhases.composite, after.gpuPhases.composite)),
    };
    const bulbDraws = {
      points: after.bulbDraws.points - before.bulbDraws.points,
      quads: after.bulbDraws.quads - before.bulbDraws.quads,
      attrPos: after.bulbDraws.attrPos - before.bulbDraws.attrPos,
      attrCol: after.bulbDraws.attrCol - before.bulbDraws.attrCol,
    };
    const decode = after.decode;
    const decodedFrames = (decode?.framesDecoded ?? 0) - decodedBefore;
    const decodedFps = decodedFrames / elapsedS;
    const wireFps = (wireAfter - wireBefore) / elapsedS;
    const windows = after.samples.slice(-Math.max(1, Math.floor(seconds * 2)));
    // Diagnostics after the measured window (not gated): the bulb pass split into vertex work
    // and fragments. Alternating windows of 1-pixel sprites (vertex work and primitive setup
    // only) and the normal pass, so a change of host load hits both alike.
    const bulbSplit = bench === null && gpuFrame.n > 0 ? await bulbPassSplit(page) : null;

    const checks: Check[] = [];
    const check = (name: string, value: string, limit: string, pass: boolean): void => {
      checks.push({ name, value, limit, pass });
    };
    check('points drawn', String(after.stats?.points ?? 0), String(PIXELS), (after.stats?.points ?? 0) === PIXELS);
    if (engineScenario !== null) {
      const sc = engineScenario;
      check(
        'engine: adapter class',
        `${sc.class} (${sc.adapter?.name ?? 'CPU backend'})`,
        requireHardware ? 'hardware or virtual' : 'any',
        engineRequirementHeld,
      );
      check('engine: stage pixels', String(sc.show.pixels), String(PIXELS), sc.show.pixels === PIXELS);
      for (const c of sc.checks) check(`engine: ${c.name}`, c.value, c.limit, c.pass);
    }
    check('stream source', after.source, 'engine', after.source === 'engine');
    check('decode errors', String(decode?.decodeErrors ?? -1), '0', (decode?.decodeErrors ?? -1) === 0);
    check('frames decoded in the window', String(decodedFrames), '≥ 3', decodedFrames >= 3);
    if (requireHardware)
      check(
        'GPU renderer (not software)',
        software ? `no (${info.webglRenderer || 'no WebGL'})` : `yes, ${gpuClass(info)}`,
        'hardware or virtual',
        !software,
      );
    const presentation: Check[] = [];
    const show = (name: string, value: string, limit: string, pass: boolean): void => {
      presentation.push({ name, value, limit, pass });
    };
    if (!software) {
      // App: LuxGraph's own per-frame cost, against the 16.7 ms frame (blocking).
      const ms = (d: Dist): string =>
        d.n > 0 ? `p95 ${d.p95.toFixed(2)} / p99 ${d.p99.toFixed(2)} ms (n ${String(d.n)})` : 'not measured';
      check(
        'viewport frame work (rAF callback: upload + draw)',
        ms(frameWork),
        `p95 ≤ ${(FRAME_MS / 2).toFixed(1)} ms, p99 ≤ ${FRAME_MS.toFixed(1)} ms`,
        frameWork.n > 0 && frameWork.p95 <= FRAME_MS / 2 && frameWork.p99 <= FRAME_MS,
      );
      check(
        'GPU time per frame (timer queries)',
        ms(gpuFrame),
        `p95 ≤ ${(0.75 * FRAME_MS).toFixed(1)} ms, p99 ≤ ${FRAME_MS.toFixed(1)} ms`,
        gpuFrame.n > 0 && gpuFrame.p95 <= 0.75 * FRAME_MS && gpuFrame.p99 <= FRAME_MS,
      );
      check(
        'decode → draw (display wait excluded)',
        ms(decodeToDraw),
        `p95 and p99 ≤ ${FRAME_MS.toFixed(1)} ms`,
        decodeToDraw.n > 0 && decodeToDraw.p99 <= FRAME_MS,
      );
      check('decoded frames/s', decodedFps.toFixed(2), '≥ 55', decodedFps >= 55);
      check('main-thread lag p95', `${lag.p95.toFixed(2)} ms`, '≤ 12 ms', lag.p95 <= 12);
      check('decode per frame', `${(decode?.decodeMs ?? 0).toFixed(2)} ms`, '≤ 8 ms', (decode?.decodeMs ?? 99) <= 8);
      check(
        'colour upload per frame',
        `${(after.stats?.uploadMs ?? 0).toFixed(2)} ms`,
        '≤ 4 ms',
        (after.stats?.uploadMs ?? 99) <= 4,
      );

      // Presentation: bounded by the display the browser presents to (gated only where it can do
      // 60 Hz).
      show(
        'display refresh (idle page, vsync-count fit)',
        `${display.hz.toFixed(2)} Hz (median ${display.medianHz.toFixed(1)} Hz, ${(100 * display.missedFraction).toFixed(1)} % of intervals span > 1 vsync, jitter p95 ${display.jitterMs.p95.toFixed(2)} ms)`,
        '≥ 59 Hz (60 fps needs a 60 Hz display)',
        display.hz >= 59,
      );
      if (mode === 'orbit') {
        show(
          'draw rate',
          `${drawFps.toFixed(2)} fps`,
          `≥ ${String(TARGET_FPS * 0.95)} fps`,
          drawFps >= TARGET_FPS * 0.95,
        );
        show('draw interval p95', `${draws.p95.toFixed(2)} ms`, '≤ 20 ms', draws.p95 <= 20);
      } else {
        // Each arriving frame is drawn at the display's next frame; two frames landing in one
        // display frame are coalesced, so the draw count follows the stream's arrival jitter. The
        // wait is bounded by the display's cadence.
        show(
          'arrival → draw latency p95',
          `${latency.p95.toFixed(2)} ms`,
          `≤ 1.25 display periods (${(1.25 * period).toFixed(2)} ms)`,
          latency.n > 0 && latency.p95 <= 1.25 * period,
        );
        show(
          'arrival → draw latency p99',
          `${latency.p99.toFixed(2)} ms`,
          `≤ 2 display periods (${(2 * period).toFixed(2)} ms)`,
          latency.n > 0 && latency.p99 <= 2 * period,
        );
        show(
          'frames dropped after waiting > 1.25 display periods',
          `${String(lateSuperseded)} of ${String(received)} received`,
          '≤ 1 %',
          received > 0 && lateSuperseded <= 0.01 * received,
        );
      }
      if (gatePresentation) for (const c of presentation) checks.push({ ...c, name: `presentation: ${c.name}` });
    }
    const pass = checks.every((c) => c.pass);
    const result = {
      schema: 'luxgraph/studio-gpu-perf@1',
      scenario: `stage-1m-${mode}`,
      pass,
      engine: engineScenario,
      software,
      gpuClass: gpuClass(info),
      platform: process.platform,
      arch: process.arch,
      ci: process.env['CI'] !== undefined,
      browser: { name: 'chromium', version: browserVersion, headed: process.env['LUX_GPU_PERF_HEADED'] === '1' },
      gpu: info,
      viewportBackend: after.backend,
      pixels: PIXELS,
      warmupS,
      measuredS: elapsedS,
      display: {
        hz: display.hz,
        periodMs: display.periodMs,
        medianHz: display.medianHz,
        missedFraction: display.missedFraction,
        jitterMs: display.jitterMs,
        rafIntervalsMs: display.intervals,
      },
      loadedMainThreadRaf: {
        hz: loadedRaf.hz,
        missedFraction: loadedRaf.missedFraction,
        intervalsMs: loadedRaf.intervals,
      },
      draws: { count: intervals.length, fps: drawFps, intervalsMs: draws },
      present: {
        received,
        drawn: latency.n,
        superseded: supersededAges.length,
        supersededLate: lateSuperseded,
        latencyMs: latency,
        supersededAgeMs: dist(supersededAges),
      },
      statsWindowsFps: windows,
      stream: {
        wireFps: fixture === null ? null : wireFps,
        decodedFps,
        decodeMs: decode?.decodeMs ?? null,
        keyframeRequests: decode?.keyframeRequests,
      },
      viewport: {
        cpuMs: after.stats?.cpuMs ?? null,
        gpuMs: after.stats?.gpuMs ?? null,
        uploadMs: after.stats?.uploadMs ?? null,
        framesDroppedLastWindow: after.stats?.framesDropped ?? null,
      },
      app: {
        frameWorkMs: frameWork,
        gpuFrameMs: gpuFrame,
        gpuPhasesMs: gpuPhases,
        decodeToDrawMs: decodeToDraw,
        bulbDraws,
        bulbSplitMs: bulbSplit,
      },
      mainThreadLagMs: lag,
      checks,
      presentation: {
        status: software ? 'not measured (software renderer)' : gatePresentation ? 'gated' : 'skipped',
        environmentCappedHz: display.hz,
        idleBaseline: {
          hz: display.hz,
          medianHz: display.medianHz,
          missedFraction: display.missedFraction,
          jitterP95Ms: display.jitterMs.p95,
        },
        checks: presentation,
      },
    };
    const dir = outDir();
    writeFileSync(join(dir, `stage-1m-${mode}.json`), `${JSON.stringify(result, null, 2)}\n`);
    writeFileSync(join(dir, `stage-1m-${mode}.md`), markdown(result));
    test.info().annotations.push({
      type: 'perf',
      description: `${mode}: ${drawFps.toFixed(1)} fps (interval p50/p95/p99/max ${draws.p50.toFixed(1)}/${draws.p95.toFixed(1)}/${draws.p99.toFixed(1)}/${draws.max.toFixed(1)} ms), decoded ${decodedFps.toFixed(1)}/s, display ${display.hz.toFixed(1)} Hz, ${info.webglRenderer || 'no WebGL renderer'} (${after.backend ?? '?'})${software ? ' [software]' : ''}`,
    });
    for (const c of checks) expect.soft(c.pass, `${c.name}: ${c.value} (limit ${c.limit})`).toBe(true);
  } finally {
    await fixture?.close();
    if (bench !== null) {
      if (test.info().status !== 'passed') console.error(bench.log().slice(-20_000));
      await bench.close();
    }
  }
}

/** Bulb pass with 1-pixel sprites vs. the normal pass, alternating (diagnostics). */
interface BulbSplit {
  /** Normal bulb pass, ms. */
  readonly full: Dist;
  /** Every bulb a 1-pixel sprite: vertex work and primitive setup, ms. */
  readonly vertex: Dist;
}

async function bulbPassSplit(page: Page): Promise<BulbSplit> {
  const full: number[] = [];
  const vertex: number[] = [];
  const legMs = 1500;
  for (let i = 0; i < 6; i += 1) {
    const probe: 'vertex' | null = i % 2 === 0 ? 'vertex' : null;
    await page.evaluate((p) => {
      (window as PerfWindow).__luxgraphProbe?.(p);
    }, probe);
    // Results lag the draw by a few frames: skip the switch-over.
    await page.waitForTimeout(250);
    const a = await report(page);
    await page.waitForTimeout(legMs);
    const b = await report(page);
    const added = b.gpuPhases.bulbs.slice(
      b.gpuPhases.bulbs.length - Math.max(0, b.gpuPhases.bulbs.length - a.gpuPhases.bulbs.length),
    );
    (probe === null ? full : vertex).push(...added);
  }
  await page.evaluate(() => {
    (window as PerfWindow).__luxgraphProbe?.(null);
  });
  return { full: dist(full), vertex: dist(vertex) };
}

/** Host contention of the window, from work whose cost never changes (diagnostics). */
function contention(app: { readonly frameWorkMs: Dist; readonly gpuPhasesMs: { readonly bloom: Dist } }): string {
  const bloom = app.gpuPhasesMs.bloom;
  if (bloom.n === 0)
    return `Host contention (not gated): no GPU timer queries; viewport frame work, the same CPU work every frame, p50 ${app.frameWorkMs.p50.toFixed(2)} ms.`;
  const ratio = bloom.p50 > 0 ? bloom.p95 / bloom.p50 : 0;
  return `Host contention (not gated): bloom, the same few draws every frame, p95 / p50 ${ratio.toFixed(2)} (p50 ${bloom.p50.toFixed(2)} ms, p95 ${bloom.p95.toFixed(2)} ms, max ${bloom.max.toFixed(2)} ms); viewport frame work, the same CPU work every frame, p50 ${app.frameWorkMs.p50.toFixed(2)} ms. On the macOS runner's paravirtual GPU quiet runs measured a bloom p95 / p50 of 1.3–1.4 and a frame-work p50 of 0.22–0.24 ms; a ratio above 3 means GPU time spent on other work inside the timer queries (docs/dev/PERF.md).`;
}

async function withTimeout<T>(p: Promise<T>, ms: number, what: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const t = new Promise<never>((_, reject) => {
    timer = setTimeout(() => {
      reject(new Error(`${what} within ${String(ms / 1000)} s`));
    }, ms);
  });
  try {
    return await Promise.race([p, t]);
  } finally {
    clearTimeout(timer);
  }
}

function markdown(r: {
  readonly scenario: string;
  readonly pass: boolean;
  readonly engine: BenchScenario | null;
  readonly software: boolean;
  readonly gpuClass: GpuClass;
  readonly platform: string;
  readonly browser: { readonly version: string; readonly headed: boolean };
  readonly gpu: GpuInfo;
  readonly viewportBackend: string | null;
  readonly display: {
    readonly hz: number;
    readonly medianHz: number;
    readonly missedFraction: number;
    readonly jitterMs: Dist;
  };
  readonly draws: { readonly count: number; readonly fps: number; readonly intervalsMs: Dist };
  readonly present: {
    readonly received: number;
    readonly drawn: number;
    readonly superseded: number;
    readonly supersededLate: number;
    readonly latencyMs: Dist;
  };
  readonly stream: { readonly wireFps: number | null; readonly decodedFps: number };
  readonly viewport: { readonly gpuMs: number | null; readonly uploadMs: number | null };
  readonly mainThreadLagMs: Dist;
  readonly app: {
    readonly frameWorkMs: Dist;
    readonly gpuFrameMs: Dist;
    readonly gpuPhasesMs: { readonly bulbs: Dist; readonly bloom: Dist; readonly composite: Dist };
    /** Bulb-pass draws in the window by primitive (point sprites or the quad fallback). */
    readonly bulbDraws: {
      readonly points: number;
      readonly quads: number;
      readonly attrPos: number;
      readonly attrCol: number;
    };
    readonly decodeToDrawMs: Dist;
    readonly bulbSplitMs: BulbSplit | null;
  };
  readonly checks: readonly Check[];
  readonly presentation: {
    readonly status: string;
    readonly environmentCappedHz: number;
    readonly checks: readonly Check[];
  };
}): string {
  const row = (name: string, x: Dist): string =>
    `| ${name} | ${String(x.n)} | ${x.p50.toFixed(2)} | ${x.p95.toFixed(2)} | ${x.p99.toFixed(2)} | ${x.max.toFixed(2)} |`;
  const p = r.presentation;
  const d = r.draws.intervalsMs;
  const lines = [
    `## Studio 3D preview, 1 M pixels: ${r.scenario} — ${r.pass ? 'PASS' : 'FAIL'}${r.software ? ' (software renderer: reported only)' : ''}`,
    '',
    `Chromium ${r.browser.version} (${r.browser.headed ? 'headed' : 'headless'}) on ${r.platform}; WebGL renderer **${r.gpu.webglRenderer || 'n/a'}** (${r.gpu.webglVendor || 'n/a'}; class \`${r.gpuClass}\`); WebGPU ${r.gpu.webgpu === null ? 'not exposed' : r.gpu.webgpu.available ? `${r.gpu.webgpu.vendor} ${r.gpu.webgpu.architecture} ${r.gpu.webgpu.description}`.trim() + (r.gpu.webgpu.isFallbackAdapter ? ' (fallback adapter)' : '') : 'no adapter'}; viewport backend \`${r.viewportBackend ?? 'n/a'}\`; display ${r.display.hz.toFixed(2)} Hz (idle-page rAF, vsync-count fit; median ${r.display.medianHz.toFixed(1)} Hz; ${(100 * r.display.missedFraction).toFixed(1)} % of idle intervals span more than one vsync; timestamp jitter p95 ${r.display.jitterMs.p95.toFixed(2)} ms)`,
    '',
    '| Draws | Draw fps | Interval p50 / p95 / p99 / max (ms) | Decoded/s | Wire/s | Viewport GPU ms | Upload ms | Main lag p95 (ms) |',
    '|---:|---:|---|---:|---:|---:|---:|---:|',
    `| ${String(r.draws.count)} | ${r.draws.fps.toFixed(2)} | ${d.p50.toFixed(2)} / ${d.p95.toFixed(2)} / ${d.p99.toFixed(2)} / ${d.max.toFixed(2)} | ${r.stream.decodedFps.toFixed(1)} | ${r.stream.wireFps === null ? 'n/a' : r.stream.wireFps.toFixed(1)} | ${r.viewport.gpuMs === null ? 'n/a' : r.viewport.gpuMs.toFixed(2)} | ${(r.viewport.uploadMs ?? 0).toFixed(2)} | ${r.mainThreadLagMs.p95.toFixed(2)} |`,
    '',
    `Present: ${String(r.present.received)} frames received, ${String(r.present.drawn)} drawn, ${String(r.present.superseded)} coalesced (${String(r.present.supersededLate)} after waiting > 1.25 display periods); arrival-to-draw latency p50 / p95 / p99 / max ${r.present.latencyMs.p50.toFixed(2)} / ${r.present.latencyMs.p95.toFixed(2)} / ${r.present.latencyMs.p99.toFixed(2)} / ${r.present.latencyMs.max.toFixed(2)} ms.`,
    '',
    'App (per frame, blocking):',
    '',
    '| Measure | n | p50 | p95 | p99 | max (ms) |',
    '|---|---:|---:|---:|---:|---:|',
    row('viewport frame work (rAF callback)', r.app.frameWorkMs),
    row('GPU time (timer queries)', r.app.gpuFrameMs),
    row('… bulbs pass', r.app.gpuPhasesMs.bulbs),
    row('… bloom', r.app.gpuPhasesMs.bloom),
    row('… composite + grid + overlays', r.app.gpuPhasesMs.composite),
    row('decode → draw (display wait excluded)', r.app.decodeToDrawMs),
    '',
    `Bulb pass primitive: ${String(r.app.bulbDraws.points)} draws as point sprites, ${String(r.app.bulbDraws.quads)} as instanced quads (fallback when a sprite could exceed the device point size); ${String(r.app.bulbDraws.attrPos)} with positions and ${String(r.app.bulbDraws.attrCol)} with colours as vertex attributes (static positions, the wire's colour bytes), the rest from the tables.`,
    '',
    contention(r.app),
    '',
    ...(r.app.bulbSplitMs === null
      ? []
      : [
          `Bulb pass split (after the window, not gated; alternating 1.5 s legs): normal p50 / p95 ${r.app.bulbSplitMs.full.p50.toFixed(2)} / ${r.app.bulbSplitMs.full.p95.toFixed(2)} ms (n ${String(r.app.bulbSplitMs.full.n)}); 1-pixel sprites (vertex work and primitive setup) p50 / p95 ${r.app.bulbSplitMs.vertex.p50.toFixed(2)} / ${r.app.bulbSplitMs.vertex.p95.toFixed(2)} ms (n ${String(r.app.bulbSplitMs.vertex.n)}); fragments ≈ ${(r.app.bulbSplitMs.full.p50 - r.app.bulbSplitMs.vertex.p50).toFixed(2)} ms at p50.`,
          '',
        ]),
    ...engineLines(r.engine),
    ...r.checks.map((c) => `- ${c.pass ? 'pass' : '**FAIL**'}: ${c.name}: ${c.value} (limit ${c.limit})`),
    '',
    p.status === 'gated'
      ? 'Presentation (gated: this run is on a display that can present 60 Hz):'
      : p.status === 'skipped'
        ? `Presentation: **environment-capped at ${p.environmentCappedHz.toFixed(1)} Hz** (idle-page baseline above). Measured and reported, gate **skipped** — it runs only on a display that can present 60 Hz (\`LUX_GPU_PERF_PRESENTATION=gate\`: a hardware runner or the reference laptop, docs/dev/PERF.md).`
        : `Presentation: ${p.status}.`,
    '',
    ...p.checks.map(
      (c) =>
        `- ${p.status === 'gated' ? (c.pass ? 'pass' : '**FAIL**') : c.pass ? 'would pass' : 'below the gate'}: ${c.name}: ${c.value} (limit ${c.limit})`,
    ),
    '',
  ];
  return lines.join('\n');
}

/** `live`: the engine's own measurement over the same window (`lux-engine bench --serve`). */
function engineLines(e: BenchScenario | null): string[] {
  if (e === null) return [];
  const m = e.measured;
  const age = m.gpu_done_age.map(String).join(' / ');
  return [
    `Engine (same machine and GPU, \`lux-engine bench --serve\`): ${e.name}, adapter **${e.adapter?.name ?? 'CPU backend'}** (class \`${e.class}\`).`,
    '',
    '| Deadlines | Missed | Held | GPU behind | Fresh fps | Tick p50 / p95 / p99 / max (ms) | Colour p50 / p99 (ms) | Done after 1 / 2 / 3 / ≥4 ticks |',
    '|---:|---:|---:|---:|---:|---|---|---|',
    `| ${String(m.deadlines)} | ${String(m.missed)} | ${String(m.held)} | ${String(m.gpu_behind)} | ${m.fresh_fps.toFixed(1)} | ${m.tick_ms.p50.toFixed(2)} / ${m.tick_ms.p95.toFixed(2)} / ${m.tick_ms.p99.toFixed(2)} / ${m.tick_ms.max.toFixed(2)} | ${m.color_ms.p50.toFixed(2)} / ${m.color_ms.p99.toFixed(2)} | ${age} |`,
    '',
    ...e.show.gpu_diagnostics.map((d) => `- engine diagnostic: ${d}`),
    ...(e.show.gpu_diagnostics.length > 0 ? [''] : []),
  ];
}

/** `LUX_GPU_PERF_LIVE=1` runs the `live` scenario only (it needs a release engine); else the fixture ones. */
const LIVE = process.env['LUX_GPU_PERF_LIVE'] === '1';

// Trace snapshots would run on the page's main thread and be measured too.
test.use({ trace: 'off' });

test('3D preview at 1 M pixels: stream', async ({ page, browser }) => {
  test.skip(LIVE, 'LUX_GPU_PERF_LIVE=1 runs the live scenario only');
  await scenario(page, browser.version(), 'stream');
});

test('3D preview at 1 M pixels: orbiting camera', async ({ page, browser }) => {
  test.skip(LIVE, 'LUX_GPU_PERF_LIVE=1 runs the live scenario only');
  await scenario(page, browser.version(), 'orbit');
});

test('3D preview with the engine rendering a 1 M-pixel rig on the same GPU', async ({ page, browser }) => {
  test.skip(!LIVE, 'needs a release engine: LUX_GPU_PERF_LIVE=1 (docs/dev/PERF.md §4)');
  test.setTimeout(600_000);
  await scenario(page, browser.version(), 'live');
});
