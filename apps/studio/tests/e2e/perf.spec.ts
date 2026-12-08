/**
 * Renderer perf (docs/dev/M1c-frontend.md §7, 07 §5.5): the `/__perf/stage`
 * harness streams 1 M decimated pixels of a synthetic stage every animation
 * frame through the real viewport worker; the renderer must hold 60 fps.
 *
 * The target is for a real GPU. Under SwiftShader (the pinned CI image has no
 * GPU) the floor is `LUX_PERF_MIN_FPS` (default 60 with a hardware GPU, 5 in
 * software) so the test still guards the decode → upload → draw path against
 * regressions without measuring the CPU rasteriser.
 *
 * Owner: stage agent.
 */

import { expect, test } from '@playwright/test';

interface PerfWindow {
  readonly __luxgraphPerf?: {
    readonly pixels: number;
    readonly framesSent: number;
    readonly samples: readonly number[];
    readonly backend: string | null;
    readonly stats: { readonly fps: number; readonly points: number } | null;
  };
}

function minFps(software: boolean): number {
  const raw = process.env['LUX_PERF_MIN_FPS'];
  const n = raw === undefined ? Number.NaN : Number(raw);
  if (Number.isFinite(n)) return n;
  return software ? 5 : 60;
}

test('holds the frame rate at 1 M decimated pixels', async ({ page }) => {
  test.setTimeout(90_000);
  await page.goto('/__perf/stage');
  const readout = page.getByTestId('perf-readout');
  await expect(readout).toHaveAttribute('data-backend', /webgl2|webgpu/, { timeout: 30_000 });
  // Warm up (shader compile, first uploads), then sample for 5 s.
  await expect.poll(() => page.evaluate(() => (window as PerfWindow).__luxgraphPerf?.samples.length ?? 0), {
    timeout: 30_000,
  }).toBeGreaterThan(4);
  await page.waitForTimeout(5_000);
  const report = await page.evaluate(() => (window as PerfWindow).__luxgraphPerf ?? null);
  expect(report).not.toBeNull();
  if (report === null) return;
  expect(report.pixels).toBe(1_000_000);
  expect(report.stats?.points ?? 0).toBeGreaterThan(0);
  const samples = report.samples.slice(-10);
  const sorted = [...samples].sort((a, b) => a - b);
  const median = sorted[Math.floor(sorted.length / 2)] ?? 0;
  const renderer = await page.evaluate(() => {
    const gl = document.createElement('canvas').getContext('webgl2');
    const ext = gl?.getExtension('WEBGL_debug_renderer_info');
    return gl !== null && gl !== undefined && ext !== null && ext !== undefined
      ? String(gl.getParameter(ext.UNMASKED_RENDERER_WEBGL))
      : '';
  });
  const software = /swiftshader|llvmpipe|software/i.test(renderer);
  test.info().annotations.push({
    type: 'perf',
    description: `median ${median.toFixed(1)} fps over ${String(samples.length)} windows, ${String(report.stats?.points ?? 0)} points, ${renderer || 'unknown renderer'}`,
  });
  expect(median).toBeGreaterThanOrEqual(minFps(software));
});
