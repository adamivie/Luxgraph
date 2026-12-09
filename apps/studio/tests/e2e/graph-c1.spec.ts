/**
 * M1c-C1 node editor items against the mock engine (docs/dev/M1c-C1.md §5):
 * the per-node perf overlay from `telemetry_frames` (X5), Materialize on a
 * converter glyph as one `materialize_converter` command (X2), and node
 * presets stored in the project, visible to a second client (X4).
 *
 * Owner: nodeeditor agent.
 */

import { expect, type Locator, type Page, test as base } from '@playwright/test';

import { type MockEngineServer, startMockEngineServer } from './fixtures/mockEngineServer';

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

/** Plasma → Hue shift → Brightness. */
const CHAIN: Rec = {
  id: 'g1',
  name: 'Chain',
  kind: 'Content',
  nodes: {
    c1: node('c1', 'lux.gen.plasma@1', 0, 0),
    c2: node('c2', 'lux.fx.hue_shift@1', 320, 0),
    c3: node('c3', 'lux.fx.brightness@1', 640, 0),
  },
  edges: { ce1: edge('ce1', 'c1', 'c2'), ce2: edge('ce2', 'c2', 'c3') },
};

/**
 * Gradient (a colour field) → Project (a texture input): an automatic Field-to-texture node on
 * the wire (a Rasterize alone would be applied by the input itself: nothing to materialize).
 */
const CONVERT: Rec = {
  id: 'gv',
  name: 'Convert',
  kind: 'Content',
  nodes: { v1: node('v1', 'lux.gen.gradient@1', 0, 0), v2: node('v2', 'lux.conv.project@1', 420, 0) },
  edges: { ve1: edge('ve1', 'v1', 'v2') },
};

const test = base.extend<{ engine: MockEngineServer }>({
  // eslint-disable-next-line no-empty-pattern -- Playwright fixtures take their dependencies as a destructured object.
  engine: async ({}, use) => {
    // Chain is g1, the graph of the clip slots: it has running instances to time.
    const server = await startMockEngineServer({
      graphs: { g1: CHAIN, gv: CONVERT },
      clipSlots: true,
      playGraph: 'gv',
    });
    await use(server);
    await server.close();
  },
});

async function connect(page: Page, engine: MockEngineServer): Promise<void> {
  await page.goto('/');
  await page.getByRole('textbox', { name: 'Engine address' }).fill(engine.url);
  await page.getByRole('button', { name: 'Connect' }).click();
  await page.getByLabel('Or an access token').fill('test-token');
  await page.getByRole('button', { name: 'Use token' }).click();
  await expect(page.getByRole('heading', { name: 'Stage' })).toBeVisible();
  await page.keyboard.press('Control+2');
  await expect(page.getByRole('heading', { name: 'Content' })).toBeVisible();
}

async function openGraph(page: Page, name: string): Promise<Locator> {
  await page.getByRole('button', { name: 'Graphs…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Open graph' });
  await dialog.getByRole('combobox', { name: 'Search graphs' }).fill(name);
  await dialog
    .getByRole('option', { name: new RegExp(name) })
    .first()
    .click();
  const canvas = page.getByRole('application', { name: `Graph ${name}` });
  await expect(canvas).toBeVisible();
  return canvas;
}

const card = (page: Page, label: string): Locator =>
  page.locator(`[aria-roledescription="node"][aria-label*="${label}"]`);

test('P and the Perf chip toggle per-node cost badges from telemetry_frames', async ({ page, engine }) => {
  await connect(page, engine);
  const canvas = await openGraph(page, 'Chain');
  const chip = page.locator('[data-perf-toggle]');
  await expect(chip).toHaveAttribute('aria-pressed', 'false');
  await canvas.focus();
  await page.keyboard.press('p');
  await expect(chip).toHaveAttribute('aria-pressed', 'true');
  const badge = card(page, 'Plasma').locator('[data-perf-badge]');
  await expect(badge).toBeVisible();
  await expect(badge).toHaveAttribute('aria-label', /Plasma cost .* ms · .*%/);
  // The adapter of the mock cannot time GPU work: "GPU —" with the reason.
  await expect(badge.getByText('GPU —')).toHaveAttribute('title', 'GPU timing unavailable on this adapter');
  await chip.click();
  await expect(chip).toHaveAttribute('aria-pressed', 'false');
  await expect(page.locator('[data-perf-badge]')).toHaveCount(0);
});

test('a stalled node preview says so on its thumbnail and its perf badge (01-10)', async ({ page, engine }) => {
  await connect(page, engine);
  const canvas = await openGraph(page, 'Chain');
  const tapped = (): boolean =>
    engine.m1a.engine.allReceived('stream.open').some((m) => {
      const p = (m.params ?? {}) as Rec;
      return p['kind'] === 'node_tap' && ((p['params'] ?? {}) as Rec)['node'] === 'c1';
    });
  await expect.poll(tapped).toBe(true);
  await canvas.focus();
  await page.keyboard.press('p');
  const plasma = card(page, 'Plasma');
  await expect(plasma.locator('[data-perf-badge]')).toBeVisible();
  await expect(plasma.locator('[data-thumb-stall]')).toHaveCount(0);

  engine.m1a.engine.stallNodeTap('c1', 'no_geometry');
  const thumb = plasma.locator('[data-thumb-stall="no_geometry"]');
  await expect(thumb).toBeVisible();
  await expect(thumb).toHaveAccessibleName(/Node preview stalled: no stage layout for the thumbnail/);
  await expect(thumb.getByText('preview stalled: no geometry')).toBeVisible();
  await expect(plasma.locator('[data-perf-stall="no_geometry"]')).toHaveText('preview stalled: no geometry');
  await expect(plasma.locator('[data-perf-badge]')).toHaveAttribute('aria-label', /; Node preview stalled: /);
  // Only the stalled node says so.
  await expect(page.locator('[data-thumb-stall]')).toHaveCount(1);

  engine.m1a.engine.stallNodeTap('c1', null);
  await expect(plasma.locator('[data-thumb-stall]')).toHaveCount(0);
  await expect(plasma.locator('[data-perf-stall]')).toHaveCount(0);
});

test("the perf overlay draws the cost of a wire's hidden converter by its glyph (C1 §6.8)", async ({
  page,
  engine,
}) => {
  // Track t3's clip plays Convert (fixture `playGraph`), so its hidden Field-to-texture node is timed.
  await connect(page, engine);
  const canvas = await openGraph(page, 'Convert');
  await expect(page.getByRole('button', { name: /^Converter Field to texture on wire / })).toBeVisible();
  await expect(page.locator('[data-perf-edge]')).toHaveCount(0);
  await canvas.focus();
  await page.keyboard.press('p');
  const cost = page.locator('[data-perf-edge="ve1"]');
  await expect(cost).toBeVisible();
  await expect(cost).toHaveAttribute('aria-label', /^Converter Field to texture on wire .* cost .*(µs|ms) · .*%/);
  // The cost is the converter's, not folded into a card: the end nodes keep their own badges.
  await expect(card(page, 'Gradient').locator('[data-perf-badge]')).toBeVisible();
  // Beside the glyph, not over it.
  const glyphBox = await page.getByRole('button', { name: /^Converter Field to texture on wire / }).boundingBox();
  const costBox = await cost.boundingBox();
  expect(glyphBox).not.toBeNull();
  expect(costBox).not.toBeNull();
  if (glyphBox !== null && costBox !== null) expect(costBox.x).toBeGreaterThanOrEqual(glyphBox.x + glyphBox.width);
  await page.keyboard.press('p');
  await expect(page.locator('[data-perf-edge]')).toHaveCount(0);
});

test('Materialize on a converter glyph sends one materialize_converter and is one undo entry', async ({
  page,
  engine,
}) => {
  await connect(page, engine);
  await openGraph(page, 'Convert');
  const glyph = page.getByRole('button', { name: /^Converter / }).first();
  await expect(glyph).toBeVisible();
  await glyph.click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Materialize converter' }).click();
  await expect(card(page, 'Field to texture')).toBeVisible();
  const sent = engine.m1a.engine
    .allReceived('cmd.apply')
    .flatMap((m) => ((m.params as Rec)['commands'] as Rec[] | undefined) ?? []);
  expect(sent.some((c) => (c['args'] as Rec)['op'] === 'materialize_converter')).toBe(true);
  expect(sent.some((c) => (c['args'] as Rec)['op'] === 'add_node')).toBe(false);
  expect(engine.m1a.undoLabels()).toEqual(['Materialize converter']);
  await page.keyboard.press('Control+z');
  await expect(card(page, 'Field to texture')).toHaveCount(0);
});
