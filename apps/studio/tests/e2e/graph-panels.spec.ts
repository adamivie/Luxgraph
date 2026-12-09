import AxeBuilder from '@axe-core/playwright';
import { expect, type Locator, type Page, test as base } from '@playwright/test';

import { type MockEngineServer, startMockEngineServer } from './fixtures/mockEngineServer';

/**
 * Node editor panels against the mock engine (docs/dev/M1c-B2-node-editor.md
 * §9, 07 §27.6 tests 2 and 8): palette → ghost → solid; a Field<Color> →
 * Frame wire shows the ▦ converter glyph and clears the "required input"
 * diagnostic; 12 visible nodes hold ≤ 8 `node_tap` streams, the set never
 * changes during a pan and follows the selection after settle; axe on the
 * editor with the inspector open.
 *
 * Owner: panels agent.
 */

type Rec = Record<string, unknown>;

const str = (v: unknown): string => (typeof v === 'string' ? v : '');
/** The `node` of a `node_tap` stream's params. */
const nodeOf = (params: unknown): string =>
  typeof params === 'object' && params !== null ? str((params as Rec)['node']) : '';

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

/** A Plasma source (Field<Color>) alone: test 2 adds a Blur (Frame input) and wires it. */
const SOURCE_GRAPH: Rec = {
  id: 'gs',
  name: 'Source',
  kind: 'Content',
  nodes: { n1: node('n1', 'lux.gen.plasma@1', 0, 0) },
  edges: {},
};

/** Twelve connected nodes on a 4 × 3 grid (test 8). */
function twelveGraph(): Rec {
  const nodes: Rec = {};
  const edges: Rec = {};
  for (let i = 0; i < 12; i += 1) {
    const id = `t${String(i + 1).padStart(2, '0')}`;
    const ty = i % 4 === 0 ? 'lux.gen.plasma@1' : i % 2 === 0 ? 'lux.fx.hue_shift@1' : 'lux.fx.brightness@1';
    nodes[id] = node(id, ty, (i % 4) * 300, Math.floor(i / 4) * 240);
    if (i % 4 !== 0) edges[`te${String(i)}`] = edge(`te${String(i)}`, `t${String(i).padStart(2, '0')}`, id);
  }
  return { id: 'g12', name: 'Twelve', kind: 'Content', nodes, edges };
}

const test = base.extend<{ engine: MockEngineServer }>({
  // eslint-disable-next-line no-empty-pattern -- Playwright fixtures take their dependencies as a destructured object.
  engine: async ({}, use) => {
    const server = await startMockEngineServer({ graphs: { gs: SOURCE_GRAPH, g12: twelveGraph() } });
    await use(server);
    await server.close();
  },
});

function trackErrors(page: Page): string[] {
  const errors: string[] = [];
  page.on('pageerror', (err) => errors.push(`pageerror: ${err.message}`));
  page.on('console', (msg) => {
    if (msg.type() === 'error') errors.push(`console: ${msg.text()}`);
  });
  return errors;
}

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

/** Nodes the client opened a `node_tap` stream for (every `stream.open` so far). */
function tapOpenNodes(engine: MockEngineServer): string[] {
  return engine.m1a.engine
    .allReceived('stream.open')
    .map((m) => (m.params ?? {}) as Rec)
    .filter((p) => p['kind'] === 'node_tap')
    .map((p) => nodeOf(p['params']));
}

function tapOpens(engine: MockEngineServer): number {
  return engine.m1a.engine.allReceived('stream.open').filter((m) => ((m.params ?? {}) as Rec)['kind'] === 'node_tap')
    .length;
}

function streamCloses(engine: MockEngineServer): number {
  return engine.m1a.engine.allReceived('stream.close').length;
}

test('07 §27.6 test 2: palette → ghost → solid; Field<Color> → Frame wire shows ▦ and clears the diagnostic', async ({
  page,
  engine,
}) => {
  const errors = trackErrors(page);
  await connect(page, engine);
  const canvas = await openGraph(page, 'Source');

  // Palette from the keyboard (Tab on the canvas with nothing selected), ghost while choosing.
  await canvas.focus();
  await page.keyboard.press('Tab');
  const palette = page.getByRole('dialog', { name: 'Add node' });
  await expect(palette).toBeVisible();
  await palette.getByRole('combobox', { name: 'Search nodes' }).fill('blur');
  await expect(palette.getByRole('option').first()).toBeVisible();
  await expect(page.locator('[data-ghost="lux.fx.blur@1"]')).toBeVisible();
  await page.keyboard.press('Enter');
  await expect(palette).toHaveCount(0);
  const blur = card(page, 'Blur');
  await expect(blur).toBeVisible();
  await expect(page.locator('[data-ghost]')).toHaveCount(0);

  // The unconnected required input is reported by the engine.
  const gutter = page.getByRole('region', { name: 'Graph diagnostics' });
  // An error opens the gutter by itself (it stays collapsed for notes only).
  await expect(gutter.getByRole('button', { name: /Diagnostics/ })).toHaveAttribute('aria-expanded', 'true');
  await expect(gutter.getByText(/required input "in" of "Blur" \(lux\.fx\.blur@1\) is not connected/)).toBeVisible();

  // Wire Plasma (Field<Color>) → Blur (Frame) with the pointer: auto Rasterize, ▦ on the edge.
  const from = page.locator('[data-port="n1|out|out"]');
  const to = blur.locator('[data-port$="|in|in"]');
  const a = await from.boundingBox();
  const b = await to.boundingBox();
  if (a === null || b === null) throw new Error('ports have no boxes');
  await page.mouse.move(a.x + a.width / 2, a.y + a.height / 2);
  await page.mouse.down();
  for (let i = 1; i <= 10; i += 1)
    await page.mouse.move(a.x + ((b.x - a.x) * i) / 10 + a.width / 2, a.y + ((b.y - a.y) * i) / 10 + a.height / 2);
  await page.mouse.up();
  const glyph = page.getByLabel(/^Converter .*Rasteri[sz]e/);
  await expect(glyph).toBeVisible();
  await expect(glyph).toContainText('▦');
  await expect(gutter.getByText(/required input "in" of "Blur" \(lux\.fx\.blur@1\) is not connected/)).toHaveCount(0);

  // The engine side: one edge into the Blur's input.
  const edges = engine.m1a.engine.getAt('/graphs/gs/edges') as Rec;
  expect(Object.values(edges).some((e) => ((e as Rec)['from'] as Rec)['node'] === 'n1')).toBe(true);
  expect(errors).toEqual([]);
});

test('a diagnostic that opens the gutter does not resize the canvas or move the cards (C1)', async ({
  page,
  engine,
}) => {
  const errors = trackErrors(page);
  await connect(page, engine);
  const canvas = await openGraph(page, 'Source');
  const gutter = page.getByRole('region', { name: 'Graph diagnostics' });
  const toggle = gutter.getByRole('button', { name: /Diagnostics/ });
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  const plasma = card(page, 'Plasma');
  await expect(plasma).toBeVisible();
  const box = async (l: Locator): Promise<{ x: number; y: number; width: number; height: number }> => {
    const b = await l.boundingBox();
    if (b === null) throw new Error('no layout box');
    return b;
  };
  const before = await box(canvas);

  // An unwired Blur: its required input is reported (E0103) and the gutter opens by itself.
  await canvas.focus();
  await page.keyboard.press('Tab');
  const palette = page.getByRole('dialog', { name: 'Add node' });
  await palette.getByRole('combobox', { name: 'Search nodes' }).fill('blur');
  await expect(page.locator('[data-ghost="lux.fx.blur@1"]')).toBeVisible();
  await page.keyboard.press('Enter');
  await expect(card(page, 'Blur')).toBeVisible();
  await expect(toggle).toHaveAttribute('aria-expanded', 'true');
  await expect(gutter.getByText(/required input "in" of "Blur" \(lux\.fx\.blur@1\) is not connected/)).toBeVisible();
  const plasmaThen = await box(plasma);
  // Give a late layout or reveal a few frames to show up: nothing moves any more.
  await page.waitForTimeout(300);
  const after = await box(canvas);
  expect(after.width).toBe(before.width);
  expect(after.x).toBe(before.x);
  const plasmaLater = await box(plasma);
  expect(plasmaLater.x).toBe(plasmaThen.x);
  expect(plasmaLater.y).toBe(plasmaThen.y);
  // Wired, the error clears and the gutter collapses: still the same canvas.
  const from = page.locator('[data-port="n1|out|out"]');
  const to = card(page, 'Blur').locator('[data-port$="|in|in"]');
  const a = await box(from);
  const b = await box(to);
  await page.mouse.move(a.x + a.width / 2, a.y + a.height / 2);
  await page.mouse.down();
  for (let i = 1; i <= 10; i += 1)
    await page.mouse.move(a.x + ((b.x - a.x) * i) / 10 + a.width / 2, a.y + ((b.y - a.y) * i) / 10 + a.height / 2);
  await page.mouse.up();
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  expect((await box(canvas)).width).toBe(before.width);
  expect(errors).toEqual([]);
});

test('the minimap never covers a card or a port: Fit keeps clear of it, a card under it moves it aside (C1)', async ({
  page,
  engine,
}) => {
  const errors = trackErrors(page);
  await connect(page, engine);
  const canvas = await openGraph(page, 'Twelve');
  // Every port on screen is the topmost element at its own centre (nothing floats over it).
  const covered = (): Promise<string[]> =>
    page.evaluate(() => {
      const c = document.querySelector('[role="application"]')?.getBoundingClientRect();
      if (c === undefined) return ['no canvas'];
      return [...document.querySelectorAll<HTMLElement>('[data-port]')]
        .filter((el) => {
          const r = el.getBoundingClientRect();
          const x = r.x + r.width / 2;
          const y = r.y + r.height / 2;
          // Off the canvas (panned away) or under its toolbar row: not on screen.
          if (x < c.x || x > c.right || y < c.y + 48 || y > c.bottom) return false;
          const top = document.elementFromPoint(x, y);
          return (
            top !== null &&
            !el.contains(top) &&
            !top.contains(el) &&
            top.closest('[aria-roledescription="node"]') === null
          );
        })
        .map((el) => el.dataset['port'] ?? '');
    });
  await canvas.getByRole('toolbar', { name: 'Canvas view' }).getByRole('button', { name: 'Fit', exact: true }).click();
  await page.waitForTimeout(400);
  expect(await covered()).toEqual([]);
  // Fitted clear of its corner, the minimap is shown and usable.
  await expect(page.getByRole('img', { name: /^Minimap/ })).toBeVisible();

  // Pan a card into the bottom-right corner: the minimap steps aside, the card's ports stay reachable.
  const box = await canvas.boundingBox();
  const t01 = await page.locator('[aria-roledescription="node"][data-node="t01"]').boundingBox();
  if (box === null || t01 === null) throw new Error('no layout box');
  await canvas.focus();
  await page.keyboard.down('Space');
  await page.mouse.move(t01.x + 10, t01.y + 10);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width - 120, box.y + box.height - 60, { steps: 8 });
  await page.mouse.up();
  await page.keyboard.up('Space');
  await expect(page.getByRole('img', { name: /^Minimap/ })).toBeHidden();
  expect(await covered()).toEqual([]);
  expect(errors).toEqual([]);
});

test('07 §27.6 test 8: 12 visible nodes hold ≤ 8 taps; the set never changes during a pan and follows the selection after settle', async ({
  page,
  engine,
}) => {
  const errors = trackErrors(page);
  await connect(page, engine);
  const canvas = await openGraph(page, 'Twelve');
  await canvas.focus();
  await page.keyboard.press('Shift+F');
  await expect(page.locator('[aria-roledescription="node"]')).toHaveCount(12);

  await expect.poll(() => engine.m1a.engine.openNodeTaps(), { message: 'taps open after settle' }).toBeGreaterThan(0);
  await page.waitForTimeout(1500);
  expect(engine.m1a.engine.openNodeTaps()).toBeLessThanOrEqual(8);

  // A scripted pan: no stream opens or closes while it runs.
  const opens = tapOpens(engine);
  const closes = streamCloses(engine);
  const box = await canvas.boundingBox();
  if (box === null) throw new Error('canvas has no box');
  const cx = box.x + box.width / 2;
  const cy = box.y + box.height / 2;
  await page.mouse.move(cx, cy);
  await page.mouse.down({ button: 'middle' });
  for (let i = 1; i <= 20; i += 1) {
    await page.mouse.move(cx + i * 6, cy + i * 2);
    await page.waitForTimeout(30);
  }
  expect(tapOpens(engine)).toBe(opens);
  expect(streamCloses(engine)).toBe(closes);
  await page.mouse.up({ button: 'middle' });
  // Back to every node in view.
  await canvas.focus();
  await page.keyboard.press('Shift+F');
  await page.waitForTimeout(1200);

  // Select a node whose tap is not open: its tap opens after settle, the total stays ≤ 8.
  const openNow = new Set(tapOpenNodes(engine));
  const target = Object.keys(twelveGraph()['nodes'] as Rec).find((id) => !openNow.has(id)) ?? 't01';
  const before = tapOpens(engine);
  const targetCard = page.locator(`[aria-roledescription="node"][data-node="${target}"]`);
  await targetCard.click();
  await expect
    .poll(() => tapOpenNodes(engine).includes(target), {
      message: `the selected node ${target} gets a tap after settle`,
      timeout: 5000,
    })
    .toBe(true);
  expect(tapOpens(engine)).toBeGreaterThan(before);
  expect(engine.m1a.engine.openNodeTaps()).toBeLessThanOrEqual(8);
  expect(errors).toEqual([]);
});

test('the node editor with the inspector open passes axe', async ({ page, engine }) => {
  await connect(page, engine);
  await openGraph(page, 'Twelve');
  await page.locator('[aria-roledescription="node"][data-node="t02"]').click();
  await expect(page.getByRole('region', { name: 'Graph diagnostics' })).toBeVisible();
  const results = await new AxeBuilder({ page }).include('main').analyze();
  expect(results.violations.map((v) => `${v.id}: ${v.help}`)).toEqual([]);
});
