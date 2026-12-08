/**
 * Renderer perf (docs/dev/M1c-frontend.md §7, 07 §5.5; M1c-A2 W13): the
 * `/__perf/stage` harness receives 1 M pixels of a synthetic stage at 60 Hz
 * as LXB1 frames (rgb565, delta + LZ4) from a WebSocket fixture
 * (`fixtures/perfStreamServer.ts`) through the app's real path — net worker →
 * decode worker → viewport worker; the renderer must hold 60 fps.
 *
 * The 60 fps target is for a hardware GPU. Under SwiftShader (the pinned CI
 * image has no GPU) drawing 1 M bulbs at 1440 × 900 takes the CPU rasteriser
 * well over a second, so there the floor (`LUX_PERF_MIN_FPS`, default 60 on
 * hardware and 0.01 in software) only proves the stream is drawn, and the
 * test additionally guards what software can measure: the main thread stays
 * free (timer lag p95 ≤ 12 ms on hardware, 07 §23.2;
 * ≤ 50 ms in software), the stream keeps flowing at 60 Hz on the
 * main thread (frames are coalesced in the worker instead of queueing), and
 * colour uploads stay cheap.
 *
 * Owner: stage agent.
 */

import { expect, type Page, test } from '@playwright/test';

import { type PerfStreamServer, startPerfStreamServer } from './fixtures/perfStreamServer';

interface PerfWindow {
  readonly __luxgraphFramesSent?: number;
  readonly __luxgraphPerf?: {
    readonly pixels: number;
    readonly framesSent: number;
    readonly samples: readonly number[];
    readonly backend: string | null;
    readonly stats: { readonly fps: number; readonly points: number; readonly uploadMs: number } | null;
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

function minFps(software: boolean): number {
  const raw = process.env['LUX_PERF_MIN_FPS'];
  const n = raw === undefined ? Number.NaN : Number(raw);
  if (Number.isFinite(n)) return n;
  return software ? 0.01 : 60;
}

test('holds the frame rate at 1 M decimated pixels', async ({ page }) => {
  test.setTimeout(180_000);
  const engine = await startPerfStreamServer(1_000_000);
  try {
    await run(page, engine);
  } finally {
    await engine.close();
  }
});

async function run(page: Page, engine: PerfStreamServer): Promise<void> {
  await page.goto(`/__perf/stage?engine=${encodeURIComponent(engine.url)}&token=perf`);
  const readout = page.getByTestId('perf-readout');
  await expect(readout).toHaveAttribute('data-backend', /webgl2|webgpu/, { timeout: 30_000 });
  const renderer = await page.evaluate(() => {
    const gl: WebGL2RenderingContext | null = document.createElement('canvas').getContext('webgl2');
    const ext: WEBGL_debug_renderer_info | null = gl === null ? null : gl.getExtension('WEBGL_debug_renderer_info');
    return gl === null || ext === null ? '' : String(gl.getParameter(ext.UNMASKED_RENDERER_WEBGL));
  });
  const software = /swiftshader|llvmpipe|software/i.test(renderer);
  // Warm up (shader compile, first uploads): a few stats windows on hardware; in
  // software a single drawn 1 M-bulb frame can take several seconds.
  await expect
    .poll(() => page.evaluate(() => (window as PerfWindow).__luxgraphPerf?.samples.length ?? 0), {
      timeout: 90_000,
    })
    .toBeGreaterThan(software ? 0 : 4);
  const sentBefore = await page.evaluate(() => (window as PerfWindow).__luxgraphFramesSent ?? 0);
  const wireBefore = engine.framesSent();
  const t0 = Date.now();
  // Main thread (07 §23.2 "main-thread p95 ≤ 12 ms" with the 1 M stream): how late a 16 ms timer
  // fires over the same 5 s. Event-loop lag measures main-thread work directly; rAF would
  // measure the compositor, which software WebGL starves in the headless container.
  const ui = await page.evaluate(
    () =>
      new Promise<{ readonly samples: number; readonly p95: number }>((resolve) => {
        const lags: number[] = [];
        const start = performance.now();
        let due = start + 16;
        const probe = (): void => {
          const now = performance.now();
          lags.push(Math.max(0, now - due));
          if (now - start < 5_000) {
            due = now + 16;
            setTimeout(probe, 16);
          } else {
            lags.sort((x, y) => x - y);
            resolve({ samples: lags.length, p95: lags[Math.floor(lags.length * 0.95)] ?? Infinity });
          }
        };
        setTimeout(probe, 16);
      }),
  );
  const sentAfter = await page.evaluate(() => (window as PerfWindow).__luxgraphFramesSent ?? 0);
  const wireAfter = engine.framesSent();
  const elapsed = Date.now() - t0;
  const report = await page.evaluate(() => (window as PerfWindow).__luxgraphPerf ?? null);
  expect(report).not.toBeNull();
  if (report === null) return;
  expect(report.pixels).toBe(1_000_000);
  expect(report.stats?.points ?? 0).toBe(1_000_000);
  const samples = report.samples.slice(-10);
  const sorted = [...samples].sort((a, b) => a - b);
  const median = sorted[Math.floor(sorted.length / 2)] ?? 0;
  test.info().annotations.push({
    type: 'perf',
    description: `median ${median.toFixed(2)} fps over ${String(samples.length)} windows, ${String(report.stats?.points ?? 0)} points, ${renderer || 'unknown renderer'}`,
  });
  test.info().annotations.push({
    type: 'perf',
    description: `main thread: ${String(ui.samples)} timer samples in 5 s, lag p95 ${ui.p95.toFixed(2)} ms`,
  });
  expect(median).toBeGreaterThanOrEqual(minFps(software));
  // The worker draws; the main thread stays free. 07 §23.2 sets p95 ≤ 12 ms on the reference
  // laptop; in software (a loaded container sharing its CPUs with SwiftShader and the other
  // workers) 50 ms still catches any frame work landing on the main thread.
  expect(ui.samples).toBeGreaterThan(100);
  expect(ui.p95).toBeLessThanOrEqual(software ? 50 : 12);
  // Frames keep flowing through the net and decode workers while the main thread only forwards
  // the decoded buffers to the viewport (one 2 MB rgb565 frame every 16.7 ms on the wire).
  expect(report.source).toBe('engine');
  const sentRate = ((sentAfter - sentBefore) * 1000) / Math.max(1, elapsed);
  const decode = report.decode;
  expect(decode).not.toBeNull();
  if (decode === null) return;
  const decodedWindows = decode.fps.slice(-5);
  const decodedMedian = [...decodedWindows].sort((a, b) => a - b)[Math.floor(decodedWindows.length / 2)] ?? 0;
  test.info().annotations.push({
    type: 'perf',
    description: `decode worker: ${decodedMedian.toFixed(1)} frames/s, ${decode.decodeMs.toFixed(2)} ms per frame, ${String(decode.framesDecoded)} decoded, ${String(decode.keyframeRequests)} keyframe requests, fixture sent ${String(engine.framesSent())}`,
  });
  // The stream is on the wire at 60 Hz (the fixture skips pushes only while the socket drains).
  const wireRate = ((wireAfter - wireBefore) * 1000) / Math.max(1, elapsed);
  expect(wireRate).toBeGreaterThan(30);
  if (software) {
    // Decoded buffers return to the decoder's pool when the viewport takes the next frame; a
    // software viewport drawing 1 M bulbs every few seconds paces delivery, so here the path is
    // proven by frames arriving decoded, not by their rate.
    expect(decode.framesDecoded).toBeGreaterThanOrEqual(3);
  } else {
    expect(sentRate).toBeGreaterThan(30);
    expect(decodedMedian).toBeGreaterThanOrEqual(55);
  }
  // Decode time per frame (07 §27.8): well inside a 60 Hz frame on hardware.
  expect(decode.decodeMs).toBeGreaterThan(0);
  expect(decode.decodeMs).toBeLessThan(software ? 100 : 8);
  // No keyframe-request loop: the stream starts on a keyframe and deltas apply cleanly.
  expect(decode.decodeErrors).toBe(0);
  expect(decode.keyframeRequests).toBeLessThanOrEqual(2);
  expect(engine.keyframeRequests()).toBeLessThanOrEqual(2);
  // One coalesced texture upload per drawn frame, not one per received frame.
  expect(report.stats?.uploadMs ?? 0).toBeLessThan(software ? 50 : 4);
}
