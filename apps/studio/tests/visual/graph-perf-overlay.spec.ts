import { expect, type Locator, type Page, test as base } from '@playwright/test';

import { type MockEngineServer, startMockEngineServer } from '../e2e/fixtures/mockEngineServer';

/**
 * Per-node perf overlay golden (07 §8.8 R9, M1c-C1 X5): cost pills with heat
 * on a running graph (the mock's synthetic `telemetry_frames`, deterministic
 * per node id), the "GPU —" note of an adapter without timestamps and the lit
 * Perf chip.
 *
 * Owner: nodeeditor agent.
 */

type Rec = Record<string, unknown>;

const node = (id: string, ty: string, x: number, y: number): Rec => ({
  id,
  ty,
  label: null,
  params: {},
  bypass: false,
  on_error: null,
  pos: [x, y],
});

const edge = (id: string, from: string, to: string): Rec => ({
  id,
  from: { node: from, port: { Out: 'out' } },
  to: { node: to, port: { In: 'in' } },
});

/** g1 is the graph of the mock's clip slots, so it has running instances. */
const RUNNING: Rec = {
  id: 'g1',
  name: 'Running',
  kind: 'Content',
  nodes: {
    p1: node('p1', 'lux.gen.plasma@1', 0, 0),
    p2: node('p2', 'lux.fx.hue_shift@1', 360, 0),
    p3: node('p3', 'lux.fx.brightness@1', 720, 0),
    p4: node('p4', 'lux.gen.solid@1', 0, 420),
  },
  edges: { pe1: edge('pe1', 'p1', 'p2'), pe2: edge('pe2', 'p2', 'p3') },
};

const test = base.extend<{ engine: MockEngineServer }>({
  // eslint-disable-next-line no-empty-pattern -- Playwright fixtures take their dependencies as a destructured object.
  engine: async ({}, use) => {
    const server = await startMockEngineServer({ graphs: { g1: RUNNING }, clipSlots: true });
    await use(server);
    await server.close();
  },
});

async function openRunning(page: Page, engine: MockEngineServer): Promise<Locator> {
  await page.goto('/');
  await page.getByRole('textbox', { name: 'Engine address' }).fill(engine.url);
  await page.getByRole('button', { name: 'Connect' }).click();
  await page.getByLabel('Or an access token').fill('test-token');
  await page.getByRole('button', { name: 'Use token' }).click();
  await expect(page.getByRole('heading', { name: 'Stage' })).toBeVisible();
  await page.keyboard.press('Control+2');
  await page.getByRole('button', { name: 'Graphs…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Open graph' });
  await dialog.getByRole('combobox', { name: 'Search graphs' }).fill('Running');
  await dialog
    .getByRole('option', { name: /Running/ })
    .first()
    .click();
  const canvas = page.getByRole('application', { name: 'Graph Running' });
  await expect(canvas).toBeVisible();
  await expect(page.locator('[aria-roledescription="node"]')).toHaveCount(4);
  await page.evaluate(async () => {
    await document.fonts.ready;
  });
  return canvas;
}

test('perf overlay: cost pills with heat and the lit Perf chip', async ({ page, engine }) => {
  const canvas = await openRunning(page, engine);
  await page.locator('[data-perf-toggle]').click();
  await expect(page.locator('[data-perf-badge]')).toHaveCount(4);
  await page.mouse.move(0, 0);
  await page.waitForTimeout(300);
  await expect(canvas).toHaveScreenshot('graph-perf-overlay.png', {
    mask: [page.locator('[aria-roledescription="node"] canvas')],
  });
  await expect(page.locator('[data-perf-toggle]')).toHaveScreenshot('graph-perf-chip-on.png');
});
