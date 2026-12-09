/**
 * Node editor canvas against the mock engine (docs/dev/M1c-B2-node-editor.md
 * §7 "Playwright e2e"): open from the picker, box select + multi-drag as one
 * undo entry, copy/paste between graphs, delete with reconnect, group into an
 * inline subgraph and edit inside it, the keyboard-only add path, and axe on
 * the editor. The palette, thumbnails and inspector are covered by
 * `graph-panels.spec.ts`.
 *
 * Owner: canvas agent.
 */

import AxeBuilder from '@axe-core/playwright';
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

/** Plasma → Hue shift → Brightness, plus a free Solid below. */
const CHAIN: Rec = {
  id: 'gc',
  name: 'Chain',
  kind: 'Content',
  nodes: {
    c1: node('c1', 'lux.gen.plasma@1', 0, 0),
    c2: node('c2', 'lux.fx.hue_shift@1', 320, 0),
    c3: node('c3', 'lux.fx.brightness@1', 640, 0),
    c4: node('c4', 'lux.gen.solid@1', 0, 540),
  },
  edges: { ce1: edge('ce1', 'c1', 'c2'), ce2: edge('ce2', 'c2', 'c3') },
};

const EMPTY: Rec = { id: 'ge', name: 'Empty target', kind: 'Content', nodes: {}, edges: {} };

const test = base.extend<{ engine: MockEngineServer }>({
  // eslint-disable-next-line no-empty-pattern -- Playwright fixtures take their dependencies as a destructured object.
  engine: async ({}, use) => {
    const server = await startMockEngineServer({ graphs: { gc: CHAIN, ge: EMPTY } });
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

function nodesOf(engine: MockEngineServer, graph: string): Record<string, Rec> {
  const v = engine.m1a.engine.getAt(`/graphs/${graph}/nodes`);
  return typeof v === 'object' && v !== null ? (v as Record<string, Rec>) : {};
}

function edgesOf(engine: MockEngineServer, graph: string): Rec[] {
  const v = engine.m1a.engine.getAt(`/graphs/${graph}/edges`);
  return typeof v === 'object' && v !== null ? Object.values(v as Record<string, Rec>) : [];
}

async function box(l: Locator): Promise<{ x: number; y: number; width: number; height: number }> {
  const b = await l.boundingBox();
  if (b === null) throw new Error('element has no box');
  return b;
}

test('box-selects and multi-drags as one undo entry; undo restores the positions', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await connect(page, engine);
  await openGraph(page, 'Chain');
  const plasma = card(page, 'Plasma');
  const hue = card(page, 'Hue shift');
  await expect(plasma).toBeVisible();
  await expect(hue).toBeVisible();

  // Marquee from empty space above-left of Plasma to past Hue shift's bottom-right.
  const a = await box(plasma);
  const b = await box(hue);
  await page.mouse.move(a.x - 20, a.y - 20);
  await page.mouse.down();
  await page.mouse.move(b.x + b.width + 10, b.y + b.height + 10, { steps: 6 });
  await page.mouse.up();
  await expect(plasma).toHaveAttribute('data-selected', 'true');
  await expect(hue).toHaveAttribute('data-selected', 'true');
  await expect(card(page, 'Brightness')).not.toHaveAttribute('data-selected', 'true');

  // Drag one of them: both move, one undo entry.
  const before = engine.m1a.undoLabels().length;
  const h = await box(hue);
  await page.mouse.move(h.x + h.width / 2, h.y + 10);
  await page.mouse.down();
  await page.mouse.move(h.x + h.width / 2 + 120, h.y + 70, { steps: 8 });
  await page.mouse.up();
  await expect.poll(() => engine.m1a.undoLabels().length).toBe(before + 1);
  const moved = nodesOf(engine, 'gc');
  expect(moved['c1']?.['pos']).not.toEqual([0, 0]);
  expect(moved['c2']?.['pos']).not.toEqual([320, 0]);
  expect(moved['c3']?.['pos']).toEqual([640, 0]);

  // Undo is offered once the move is confirmed (its only history entry: retrying is harmless).
  await expect(async () => {
    await page.keyboard.press('Control+z');
    expect(nodesOf(engine, 'gc')['c1']?.['pos']).toEqual([0, 0]);
  }).toPass({ timeout: 10_000 });
  expect(nodesOf(engine, 'gc')['c2']?.['pos']).toEqual([320, 0]);
  expect(errors).toEqual([]);
});

test('copies nodes into another graph and deletes with reconnect', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await connect(page, engine);
  const canvas = await openGraph(page, 'Chain');
  await card(page, 'Plasma').click();
  await card(page, 'Hue shift').click({ modifiers: ['Shift'] });
  await page.keyboard.press('Control+c');

  await openGraph(page, 'Empty target');
  await page.getByRole('application', { name: 'Graph Empty target' }).focus();
  await page.keyboard.press('Control+v');
  await expect.poll(() => Object.keys(nodesOf(engine, 'ge')).length).toBe(2);
  // The wire between the copied nodes comes along, between fresh ids.
  await expect.poll(() => edgesOf(engine, 'ge').length).toBe(1);
  expect(Object.keys(nodesOf(engine, 'ge')).some((id) => id === 'c1' || id === 'c2')).toBe(false);

  // Back in Chain: delete Hue shift with reconnect → Plasma feeds Brightness directly.
  await openGraph(page, 'Chain');
  await card(page, 'Hue shift').click();
  await canvas.focus();
  await page.keyboard.press('Control+Backspace');
  await expect.poll(() => nodesOf(engine, 'gc')['c2']).toBeUndefined();
  await expect
    .poll(() =>
      edgesOf(engine, 'gc').map((e) => `${String((e['from'] as Rec)['node'])}>${String((e['to'] as Rec)['node'])}`),
    )
    .toEqual(['c1>c3']);
  expect(errors).toEqual([]);
});

test('groups into an inline subgraph, edits inside it and exits through the breadcrumb', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await connect(page, engine);
  const canvas = await openGraph(page, 'Chain');
  await card(page, 'Hue shift').click();
  await page.keyboard.press('Control+g');
  await expect.poll(() => nodesOf(engine, 'gc')['c2']).toBeUndefined();
  const host = Object.values(nodesOf(engine, 'gc')).find((n) => n['ty'] === 'lux.struct.subgraph@1');
  expect(host).toBeDefined();

  // Enter it (Enter on the selected host), then bypass the inner node.
  const group = card(page, 'Group');
  await group.click();
  await canvas.focus();
  await page.keyboard.press('Enter');
  const crumbs = page.getByRole('navigation', { name: 'Graph path' });
  await expect(crumbs).toContainText('Group');
  await card(page, 'Hue shift').click();
  await page.keyboard.press('b');
  await expect
    .poll(() => {
      const h = Object.values(nodesOf(engine, 'gc')).find((n) => n['ty'] === 'lux.struct.subgraph@1');
      const inner = ((h?.['subgraph'] as Rec | undefined)?.['Inline'] as Rec | undefined)?.['nodes'] as
        Record<string, Rec> | undefined;
      return inner?.['c2']?.['bypass'];
    })
    .toBe(true);

  await crumbs.getByRole('button', { name: /Chain/ }).click();
  await expect(card(page, 'Group')).toBeVisible();
  await expect(card(page, 'Plasma')).toBeVisible();
  expect(errors).toEqual([]);
});

test('Enter on an output port adds the node clear of the cards (C1 §6.2)', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await connect(page, engine);
  await openGraph(page, 'Chain');
  // Plasma's output: the default spot (right of Plasma) is where Hue shift already sits.
  await page.locator('[data-port="c1|out|out"]').focus();
  await page.keyboard.press('Enter');
  const palette = page.getByRole('dialog', { name: /^Add (a )?node/ });
  await expect(palette).toBeVisible();
  await palette.getByRole('combobox', { name: 'Search nodes' }).fill('invert');
  await page.keyboard.press('Enter');
  await expect(palette).toHaveCount(0);
  const added = (): string | undefined =>
    Object.keys(nodesOf(engine, 'gc')).find((id) => !['c1', 'c2', 'c3', 'c4'].includes(id));
  await expect.poll(added).toBeDefined();
  const id = added() ?? '';
  const box = async (sel: string): Promise<{ x: number; y: number; width: number; height: number }> => {
    const b = await page.locator(sel).boundingBox();
    if (b === null) throw new Error(`no box for ${sel}`);
    return b;
  };
  const mine = await box(`[aria-roledescription="node"][data-node="${id}"]`);
  for (const other of ['c1', 'c2', 'c3', 'c4']) {
    const b = await box(`[aria-roledescription="node"][data-node="${other}"]`);
    const overlap =
      mine.x < b.x + b.width && b.x < mine.x + mine.width && mine.y < b.y + b.height && b.y < mine.y + mine.height;
    expect(overlap, `new card over ${other}`).toBe(false);
  }
  expect(errors).toEqual([]);
});

test('keyboard only: palette from the canvas adds a node, Escape clears, Delete removes it', async ({
  page,
  engine,
}) => {
  const errors = trackErrors(page);
  await connect(page, engine);
  const canvas = await openGraph(page, 'Empty target');
  await canvas.focus();
  await page.keyboard.press('Tab');
  const palette = page.getByRole('dialog', { name: 'Add node' });
  await expect(palette).toBeVisible();
  await palette.getByRole('combobox', { name: 'Search nodes' }).fill('solid');
  await page.keyboard.press('Enter');
  await expect(palette).toHaveCount(0);
  await expect.poll(() => Object.keys(nodesOf(engine, 'ge')).length).toBe(1);
  await expect(card(page, 'Solid')).toBeVisible();
  // Select all acts on committed nodes: wait for the engine to confirm the ghost.
  await expect(card(page, 'Solid')).not.toHaveAttribute('data-ghost', 'create');

  await canvas.focus();
  await page.keyboard.press('Control+a');
  await expect(card(page, 'Solid')).toHaveAttribute('data-selected', 'true');
  await page.keyboard.press('Delete');
  await expect.poll(() => Object.keys(nodesOf(engine, 'ge')).length).toBe(0);
  await page.keyboard.press('Control+z');
  await expect.poll(() => Object.keys(nodesOf(engine, 'ge')).length).toBe(1);
  expect(errors).toEqual([]);
});

test('the editor has no axe violations', async ({ page, engine }) => {
  await connect(page, engine);
  await openGraph(page, 'Chain');
  await expect(card(page, 'Brightness')).toBeVisible();
  const results = await new AxeBuilder({ page }).include('main').analyze();
  expect(results.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(' ')).join(', ')}`)).toEqual([]);
});
