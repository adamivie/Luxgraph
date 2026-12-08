/**
 * Node editor perf (docs/dev/M1c-B2-node-editor.md §6, 07 §23.2 Content
 * scenario) on the `/__perf/graph` harness: a synthetic 500-node graph
 * stays interactive through a scripted 10 s pan/zoom loop after a 3 s
 * warm-up, and a 2 000-node graph at fit-all draws blocks with at most 150
 * cards mounted.
 *
 * Main-thread budget: how late a 16 ms timer fires during the loop (event
 * loop lag measures main-thread work directly; rAF would measure the
 * compositor). The gate is 07 §23.2's CI value, 16.7 ms p95
 * (`LUX_PERF_GRAPH_P95_MS` overrides it, e.g. for slow shared runners).
 * rAF deltas and long tasks are recorded in a JSON artifact for the
 * verification report.
 *
 * Owner: canvas agent.
 */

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

function p95Budget(): number {
  const raw = process.env['LUX_PERF_GRAPH_P95_MS'];
  const n = raw === undefined ? Number.NaN : Number(raw);
  return Number.isFinite(n) && n > 0 ? n : 16.7;
}

async function report(page: Page): Promise<GraphPerfWindow['__luxgraphGraphPerf']> {
  return page.evaluate(() => (window as GraphPerfWindow).__luxgraphGraphPerf);
}

/** Starts the in-page probes (timer lag, rAF deltas, long tasks) for `ms`; resolves with the stats. */
function startProbes(page: Page, ms: number): Promise<LoopResult> {
  return page.evaluate(
    (duration) =>
      new Promise<LoopResult>((resolve) => {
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

  // Zoom in to `full` LOD first so the loop exercises mounted cards, not only blocks.
  const b = await canvas.boundingBox();
  if (b === null) throw new Error('canvas has no box');
  const cx = b.x + b.width / 2;
  const cy = b.y + b.height / 2;
  await page.mouse.move(cx, cy);
  for (let i = 0; i < 12; i += 1) await page.mouse.wheel(0, -240);
  await expect.poll(async () => (await report(page))?.lod, { timeout: 10_000 }).toBe('full');

  const probes = startProbes(page, 10_000);
  const t0 = Date.now();
  let step = 0;
  while (Date.now() - t0 < 10_000) {
    // Pan (horizontal wheel), then a zoom wobble that crosses the compact threshold.
    const phase = step % 40;
    if (phase < 20) await page.mouse.wheel(phase < 10 ? 60 : -60, 0);
    else await page.mouse.wheel(0, phase < 30 ? 120 : -120);
    step += 1;
    await page.waitForTimeout(16);
  }
  const result = await probes;
  const final = await report(page);
  const artifact = { scenario: 'graph-500-pan-zoom', steps: step, ...result, hud: final };
  await testInfo.attach('graph-perf-500.json', { body: JSON.stringify(artifact, null, 2), contentType: 'application/json' });

  expect(final?.nodes).toBe(500);
  expect(final?.edges).toBeGreaterThan(550);
  expect(result.lagSamples).toBeGreaterThan(100);
  expect(result.rafFrames).toBeGreaterThan(60);
  // Virtualised: never all 500 cards at once.
  expect(final?.mounted ?? 0).toBeLessThan(500);
  expect(result.lagP95, `main-thread timer lag p95 (budget ${String(p95Budget())} ms)`).toBeLessThanOrEqual(
    p95Budget(),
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
  await expect.poll(async () => (await report(page))?.mounted ?? Infinity, { timeout: 10_000 }).toBeLessThanOrEqual(150);
});
