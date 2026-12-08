/**
 * Node editor perf (docs/dev/M1c-B2-node-editor.md §6, 07 §23.2 Content
 * scenario) on the `/__perf/graph` harness: a synthetic 500-node graph
 * stays interactive through a scripted 10 s pan/zoom loop after a 3 s
 * warm-up, and a 2 000-node graph at fit-all draws blocks with at most 150
 * cards mounted.
 *
 * Main-thread budget: how late a 16 ms timer fires while the loop runs
 * in-page (event loop lag measures main-thread work directly; rAF would
 * measure the compositor). On hardware the gate is 07 §23.2's CI value,
 * 16.7 ms p95; under a software rasteriser (the pinned CI image has no GPU)
 * it is 50 ms, as in the stage perf spec. `LUX_PERF_GRAPH_P95_MS` overrides
 * both. rAF deltas and long tasks go into a JSON artifact for the
 * verification report.
 *
 * Owner: canvas agent.
 */

import { writeFileSync } from 'node:fs';

import { expect, type Page, test } from '@playwright/test';

interface GraphPerfWindow {
  readonly __luxgraphGraphPerf?: {
    readonly nodes: number;
    readonly edges: number;
    readonly mounted: number;
    readonly lod: string;
    readonly zoom: number;
    readonly fps: readonly number[];
  };
}

interface LoopResult {
  readonly lagP95: number;
  readonly lagSamples: number;
  readonly rafP95: number;
  readonly rafFrames: number;
  readonly longTasks: number;
  readonly longTaskMs: number;
}

// Trace snapshots run on the page's main thread for every action: they would be measured too.
test.use({ trace: 'off' });

function p95Budget(software: boolean): number {
  const raw = process.env['LUX_PERF_GRAPH_P95_MS'];
  const n = raw === undefined ? Number.NaN : Number(raw);
  if (Number.isFinite(n) && n > 0) return n;
  return software ? 50 : 16.7;
}

/** True under a software rasteriser (the pinned CI image has no GPU: compositing is CPU-bound there). */
async function softwareRenderer(page: Page): Promise<boolean> {
  const renderer = await page.evaluate(() => {
    const gl: WebGL2RenderingContext | null = document.createElement('canvas').getContext('webgl2');
    const ext: WEBGL_debug_renderer_info | null = gl === null ? null : gl.getExtension('WEBGL_debug_renderer_info');
    return gl === null || ext === null ? '' : String(gl.getParameter(ext.UNMASKED_RENDERER_WEBGL));
  });
  return renderer === '' || /swiftshader|llvmpipe|software/i.test(renderer);
}

async function report(page: Page): Promise<GraphPerfWindow['__luxgraphGraphPerf']> {
  return page.evaluate(() => (window as GraphPerfWindow).__luxgraphGraphPerf);
}

/**
 * Runs the scripted pan/zoom loop inside the page for `ms` (wheel events on the canvas every
 * 16 ms: a horizontal pan, then a zoom wobble across the compact threshold) while probing timer
 * lag, rAF deltas and long tasks. In-page, so neither CDP round trips nor trace snapshots are
 * measured.
 */
function panZoomLoop(page: Page, ms: number): Promise<LoopResult & { readonly steps: number }> {
  return page.evaluate(
    (duration) =>
      new Promise<LoopResult & { readonly steps: number }>((resolve) => {
        const target = document.querySelector('[role="application"]');
        if (target === null) throw new Error('no canvas');
        const r = target.getBoundingClientRect();
        const cx = r.left + r.width / 2;
        const cy = r.top + r.height / 2;
        let steps = 0;
        const gesture = (): void => {
          const phase = steps % 40;
          const pan = phase < 20;
          target.dispatchEvent(
            new WheelEvent('wheel', {
              bubbles: true,
              cancelable: true,
              clientX: cx,
              clientY: cy,
              deltaMode: 0,
              deltaX: pan ? (phase < 10 ? 60 : -60) : 0,
              deltaY: pan ? 0 : phase < 30 ? 40 : -40,
            }),
          );
          steps += 1;
        };
        const lags: number[] = [];
        const rafs: number[] = [];
        let longTasks = 0;
        let longTaskMs = 0;
        const observer =
          typeof PerformanceObserver === 'undefined'
            ? null
            : new PerformanceObserver((list) => {
                for (const e of list.getEntries()) {
                  longTasks += 1;
                  longTaskMs += e.duration;
                }
              });
        try {
          observer?.observe({ type: 'longtask', buffered: false });
        } catch {
          // Long task timing unsupported: counts stay 0.
        }
        const start = performance.now();
        let due = start + 16;
        let lastRaf = start;
        const raf = (now: number): void => {
          rafs.push(now - lastRaf);
          lastRaf = now;
          if (now - start < duration) requestAnimationFrame(raf);
        };
        requestAnimationFrame(raf);
        const p95 = (xs: number[]): number => {
          const s = [...xs].sort((a, b) => a - b);
          return s[Math.floor(s.length * 0.95)] ?? Infinity;
        };
        const probe = (): void => {
          const now = performance.now();
          lags.push(Math.max(0, now - due));
          if (now - start < duration) {
            gesture();
            due = now + 16;
            setTimeout(probe, 16);
          } else {
            observer?.disconnect();
            resolve({
              lagP95: p95(lags),
              lagSamples: lags.length,
              rafP95: p95(rafs),
              rafFrames: rafs.length,
              longTasks,
              longTaskMs,
              steps,
            });
          }
        };
        setTimeout(probe, 16);
      }),
    ms,
  );
}

test('a 500-node graph stays interactive through a pan/zoom loop', async ({ page }, testInfo) => {
  test.setTimeout(90_000);
  await page.goto('/__perf/graph?nodes=500');
  const hud = page.getByTestId('graph-perf');
  await expect(hud).toHaveAttribute('data-nodes', '500');
  const canvas = page.getByRole('application', { name: 'Graph Perf 500' });
  await expect(canvas).toBeVisible();
  // Warm-up: layout, first wire draw, first fps windows.
  await expect.poll(async () => (await report(page))?.fps.length ?? 0, { timeout: 20_000 }).toBeGreaterThan(0);
  await page.waitForTimeout(3_000);

  // Zoom in step by step until `full` LOD, so the loop pans mounted cards and its zoom wobble
  // (10 × 40 px out, then back: about 0.55×) crosses the full ↔ compact threshold each cycle.
  const b = await canvas.boundingBox();
  if (b === null) throw new Error('canvas has no box');
  await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2);
  for (let i = 0; i < 60 && (await hud.getAttribute('data-lod')) !== 'full'; i += 1) {
    await page.mouse.wheel(0, -60);
    await page.waitForTimeout(60);
  }
  await expect(hud).toHaveAttribute('data-lod', 'full');

  const software = await softwareRenderer(page);
  const result = await panZoomLoop(page, 10_000);
  const final = await report(page);
  const artifact = { scenario: 'graph-500-pan-zoom', software, budgetMs: p95Budget(software), ...result, hud: final };
  const body = JSON.stringify(artifact, null, 2);
  writeFileSync(testInfo.outputPath('graph-perf-500.json'), body);
  await testInfo.attach('graph-perf-500.json', { body, contentType: 'application/json' });

  expect(final?.nodes).toBe(500);
  expect(final?.edges).toBeGreaterThan(550);
  expect(result.lagSamples).toBeGreaterThan(100);
  expect(result.steps).toBeGreaterThan(100);
  // Frames keep coming (in software the compositor, not the main thread, limits the rate).
  expect(result.rafFrames).toBeGreaterThan(software ? 10 : 60);
  // Virtualised: never all 500 cards at once.
  expect(final?.mounted ?? 0).toBeLessThan(500);
  expect(result.lagP95, `main-thread timer lag p95 (budget ${String(p95Budget(software))} ms)`).toBeLessThanOrEqual(
    p95Budget(software),
  );
});

test('a 2 000-node graph at fit-all draws blocks with at most 150 cards mounted', async ({ page }, testInfo) => {
  test.setTimeout(90_000);
  await page.goto('/__perf/graph?nodes=2000');
  await expect(page.getByTestId('graph-perf')).toHaveAttribute('data-nodes', '2000');
  await expect(page.getByRole('application', { name: 'Graph Perf 2000' })).toBeVisible();
  await expect.poll(async () => (await report(page))?.fps.length ?? 0, { timeout: 30_000 }).toBeGreaterThan(1);
  const r = await report(page);
  await testInfo.attach('graph-perf-2000.json', { body: JSON.stringify(r, null, 2), contentType: 'application/json' });
  expect(r?.lod).toBe('blocks');
  expect(r?.mounted ?? Infinity).toBeLessThanOrEqual(150);
  // Zooming into one corner mounts only what is visible there.
  const canvas = page.getByRole('application', { name: 'Graph Perf 2000' });
  const b = await canvas.boundingBox();
  if (b === null) throw new Error('canvas has no box');
  await page.mouse.move(b.x + 80, b.y + 80);
  for (let i = 0; i < 16; i += 1) await page.mouse.wheel(0, -240);
  await expect.poll(async () => (await report(page))?.lod, { timeout: 10_000 }).toBe('full');
  await expect
    .poll(async () => (await report(page))?.mounted ?? Infinity, { timeout: 10_000 })
    .toBeLessThanOrEqual(150);
});
