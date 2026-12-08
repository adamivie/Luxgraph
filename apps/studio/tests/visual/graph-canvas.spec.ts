import { expect, type Locator, type Page, test as base } from '@playwright/test';

import { type MockEngineServer, startMockEngineServer } from '../e2e/fixtures/mockEngineServer';

/**
 * Node editor canvas goldens (docs/dev/M1c-B2-node-editor.md §9): canvas
 * states (selected, bypassed, a marquee in progress), the three LODs on the
 * deterministic `/__perf/graph` harness, and the canvas in low-FX (VD-6).
 * Live thumbnails are masked: they are covered by the panels agent's VD-5
 * golden.
 *
 * Owner: canvas agent.
 */

type Rec = Record<string, unknown>;

const node = (id: string, ty: string, x: number, y: number, extra: Rec = {}): Rec => ({
  id,
  ty,
  label: null,
  params: {},
  bypass: false,
  on_error: null,
  pos: [x, y],
  ...extra,
});

const edge = (id: string, from: string, to: string, port = 'in'): Rec => ({
  id,
  from: { node: from, port: { Out: 'out' } },
  to: { node: to, port: { In: port } },
});

const STATES: Rec = {
  id: 'gv',
  name: 'Canvas states',
  kind: 'Content',
  nodes: {
    v1: node('v1', 'lux.gen.plasma@1', 0, 0),
    v2: node('v2', 'lux.fx.hue_shift@1', 360, 0),
    v3: node('v3', 'lux.fx.brightness@1', 720, 0, { bypass: true }),
    v4: node('v4', 'lux.gen.solid@1', 0, 540),
    v5: node('v5', 'lux.comp.blend@1', 720, 540),
  },
  edges: {
    ve1: edge('ve1', 'v1', 'v2'),
    ve2: edge('ve2', 'v2', 'v3'),
    ve3: edge('ve3', 'v3', 'v5', 'a'),
    ve4: edge('ve4', 'v4', 'v5', 'b'),
  },
};

const test = base.extend<{ engine: MockEngineServer }>({
  // eslint-disable-next-line no-empty-pattern -- Playwright fixtures take their dependencies as a destructured object.
  engine: async ({}, use) => {
    const server = await startMockEngineServer({ graphs: { gv: STATES } });
    await use(server);
    await server.close();
  },
});

async function openStates(page: Page, engine: MockEngineServer): Promise<Locator> {
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.goto('/');
  await page.getByRole('textbox', { name: 'Engine address' }).fill(engine.url);
  await page.getByRole('button', { name: 'Connect' }).click();
  await page.getByLabel('Or an access token').fill('test-token');
  await page.getByRole('button', { name: 'Use token' }).click();
  await expect(page.getByRole('heading', { name: 'Stage' })).toBeVisible();
  await page.keyboard.press('Control+2');
  await page.getByRole('button', { name: 'Graphs…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Open graph' });
  await dialog.getByRole('combobox', { name: 'Search graphs' }).fill('Canvas states');
  await dialog
    .getByRole('option', { name: /Canvas states/ })
    .first()
    .click();
  const canvas = page.getByRole('application', { name: 'Graph Canvas states' });
  await expect(canvas).toBeVisible();
  await expect(page.locator('[aria-roledescription="node"]')).toHaveCount(5);
  await page.evaluate(async () => {
    await document.fonts.ready;
  });
  await page.waitForTimeout(300);
  expect(errors).toEqual([]);
  return canvas;
}

/** Thumbnails stream from the mock taps; masked here (VD-5 owns them). */
// The thumbnail slot, not its canvas: the canvas mounts only once the first bitmap has
// filled, so a canvas locator can match nothing when the screenshot is taken early.
const thumbs = (page: Page): Locator => page.locator('[aria-roledescription="node"] [data-thumb-state]');

test('canvas states: selected, bypassed and wired nodes', async ({ page, engine }) => {
  const canvas = await openStates(page, engine);
  await page.locator('[aria-roledescription="node"][aria-label*="Hue shift"]').click();
  await expect(page.locator('[data-selected="true"]')).toHaveCount(1);
  await page.mouse.move(0, 0);
  await expect(canvas).toHaveScreenshot('graph-canvas-states.png', { mask: [thumbs(page)] });
});

test('canvas states: marquee in progress', async ({ page, engine }) => {
  const canvas = await openStates(page, engine);
  const a = await page.locator('[aria-roledescription="node"][aria-label*="Plasma"]').boundingBox();
  if (a === null) throw new Error('no Plasma card');
  await page.mouse.move(a.x - 24, a.y - 24);
  await page.mouse.down();
  await page.mouse.move(a.x + 420, a.y + 200, { steps: 5 });
  await expect(canvas).toHaveScreenshot('graph-canvas-marquee.png', { mask: [thumbs(page)] });
  await page.mouse.up();
});

test('VD-6 low-FX canvas keeps the layout', async ({ page, engine }) => {
  const canvas = await openStates(page, engine);
  const cardLoc = page.locator('[aria-roledescription="node"][aria-label*="Blend"]');
  const before = await cardLoc.boundingBox();
  await page.evaluate(() => {
    document.documentElement.setAttribute('data-fx', 'low');
  });
  await page.waitForTimeout(100);
  expect(await cardLoc.boundingBox()).toEqual(before);
  await expect(canvas).toHaveScreenshot('graph-canvas-lowfx.png', { mask: [thumbs(page)] });
});

test('LOD: full, compact and blocks on the synthetic graph', async ({ page }) => {
  await page.goto('/__perf/graph?nodes=60');
  const hud = page.getByTestId('graph-perf');
  const canvas = page.getByRole('application', { name: 'Graph Perf 60' });
  await expect(canvas).toBeVisible();
  await page.evaluate(async () => {
    await document.fonts.ready;
  });
  const b = await canvas.boundingBox();
  if (b === null) throw new Error('canvas has no box');
  await page.mouse.move(b.x + 200, b.y + 160);
  const lodNow = async (): Promise<string | null> => hud.getAttribute('data-lod');
  const zoomUntil = async (target: string, dy: number): Promise<void> => {
    for (let i = 0; i < 40 && (await lodNow()) !== target; i += 1) {
      await page.mouse.wheel(0, dy);
      await page.waitForTimeout(120);
    }
    await expect(hud).toHaveAttribute('data-lod', target, { timeout: 5_000 });
    await page.mouse.move(b.x + b.width - 4, b.y + 4);
    await page.waitForTimeout(200);
    await page.mouse.move(b.x + 200, b.y + 160);
  };
  // The fit-all of 60 nodes starts below `full`: zoom in, then out step by step.
  await zoomUntil('full', -120);
  await expect(canvas).toHaveScreenshot('graph-lod-full.png', { mask: [hud] });
  await zoomUntil('compact', 60);
  await expect(canvas).toHaveScreenshot('graph-lod-compact.png', { mask: [hud] });
  await zoomUntil('blocks', 60);
  await expect(canvas).toHaveScreenshot('graph-lod-blocks.png', { mask: [hud] });
});
