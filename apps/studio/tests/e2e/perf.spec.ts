/**
 * Renderer perf (docs/dev/M1c-frontend.md §7, 07 §5.5): the `/__perf/stage`
 * harness streams 1 M decimated pixels of a synthetic stage at 60 Hz through
 * the real viewport worker; the renderer must hold 60 fps.
 *
 * The 60 fps target is for a hardware GPU. Under SwiftShader (the pinned CI
 * image has no GPU) drawing 1 M bulbs at 1440 × 900 takes the CPU rasteriser
 * well over a second, so there the floor (`LUX_PERF_MIN_FPS`, default 60 on
 * hardware and 0.01 in software) only proves the stream is drawn, and the
 * test additionally guards what software can measure: the stream keeps
 * flowing at 60 Hz on the main thread (frames are coalesced in the
 * worker instead of queueing), and colour uploads stay cheap.
 *
 * Owner: stage agent.
 */

import { expect, test } from '@playwright/test';

interface PerfWindow {
  readonly __luxgraphFramesSent?: number;
  readonly __luxgraphPerf?: {
    readonly pixels: number;
    readonly framesSent: number;
    readonly samples: readonly number[];
    readonly backend: string | null;
    readonly stats: { readonly fps: number; readonly points: number; readonly uploadMs: number } | null;
  };
}

function minFps(software: boolean): number {
  const raw = process.env['LUX_PERF_MIN_FPS'];
  const n = raw === undefined ? Number.NaN : Number(raw);
  if (Number.isFinite(n)) return n;
  return software ? 0.01 : 60;
}

test('holds the frame rate at 1 M decimated pixels', async ({ page }) => {
  test.setTimeout(150_000);
  await page.goto('/__perf/stage');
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
  const t0 = Date.now();
  await page.waitForTimeout(5_000);
  const sentAfter = await page.evaluate(() => (window as PerfWindow).__luxgraphFramesSent ?? 0);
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
  expect(median).toBeGreaterThanOrEqual(minFps(software));
  // The feed (one 3 MB frame every 16.7 ms) never stalls the main thread.
  const sentRate = ((sentAfter - sentBefore) * 1000) / Math.max(1, elapsed);
  expect(sentRate).toBeGreaterThan(30);
  // One coalesced texture upload per drawn frame, not one per received frame.
  expect(report.stats?.uploadMs ?? 0).toBeLessThan(software ? 50 : 4);
});
