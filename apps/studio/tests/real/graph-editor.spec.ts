import { readFileSync } from 'node:fs';
import { join } from 'node:path';

import { type Locator, type Page } from '@playwright/test';

import { decodePng } from './fixtures/png';
import { FIRST_LIGHT_PIXELS } from './fixtures/engine';
import { EngineProbe, sumRange } from './fixtures/probe';
import {
  expect,
  expectLive,
  openStudio,
  palette,
  projectButton,
  reconnectBanner,
  test,
  trackErrors,
} from './fixtures/test';

/**
 * The node editor on the real engine (M1c B2 integration; docs/dev/M1c-B2-node-editor.md §7):
 * the seeded project's track graph opened from Perform, edited the way an operator edits it,
 * every step checked on the engine (`doc.get`, `graph.diagnostics`, the decoded master pixel
 * stream) and on disk.
 *
 * 1. Perform → Content: picking the "Rainbow chase" track opens the graph it plays on its clip
 *    instance; thumbnails are live `node_tap` streams with lit pixels (VD-5); a node added from
 *    the palette lands wired through an auto converter (▦ Rasterize); params of five kinds
 *    (int, enum, float, bool, colour) reach the engine; the master output follows (black and
 *    back); undo/redo walk the history.
 * 2. Group into a subgraph, enter it, edit inside, exit; save a graph preset and recall it;
 *    save; reopen (the unsaved edit is gone); restart the engine (the editor reconnects to the
 *    saved graph and its thumbnails come back live from the new engine).
 */

type Rec = Record<string, unknown>;

/** First Light's "Rainbow chase" graph and its nodes (examples/first-light/content/graphs). */
const G = '01JFG000000000000000GR0001';
const RAINBOW = '01JFG000000000000000ND0001';
const CHASE = '01JFG000000000000000ND0002';
const BLEND = '01JFG000000000000000ND0003';
const OUT = '01JFG000000000000000ND0004';
const nodePath = (node: string, rest = ''): string => `/graphs/${G}/nodes/${node}${rest}`;

const rec = (v: unknown): Rec => (typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Rec) : {});

const canvasOf = (page: Page): Locator => page.getByRole('application', { name: 'Graph Rainbow chase' });
const card = (page: Page, name: string): Locator =>
  page.locator(`[aria-roledescription="node"][aria-label^="${name},"]`);
const inspector = (page: Page): Locator => page.getByRole('region', { name: 'Right panels' });

/** Selects a node by clicking its header (cards are DOM elements on the canvas). */
async function selectNode(page: Page, name: string): Promise<void> {
  const c = card(page, name);
  await c.click({ position: { x: 24, y: 6 } });
  await expect(c).toHaveAttribute('aria-label', /, selected/);
  await expect(page.getByRole('textbox', { name: 'Node label' })).toBeVisible();
}

/** Drags a wire from one port to another in small steps (the canvas classifies the drop live). */
async function dragWire(page: Page, from: Locator, to: Locator): Promise<void> {
  const a = await from.boundingBox();
  const b = await to.boundingBox();
  if (a === null || b === null) throw new Error('ports have no layout boxes');
  const ax = a.x + a.width / 2;
  const ay = a.y + a.height / 2;
  const bx = b.x + b.width / 2;
  const by = b.y + b.height / 2;
  await page.mouse.move(ax, ay);
  await page.mouse.down();
  for (let i = 1; i <= 12; i += 1) await page.mouse.move(ax + ((bx - ax) * i) / 12, ay + ((by - ay) * i) / 12);
  await page.mouse.up();
}

/** Edges of the graph on the engine, as `from.node → to.node:port` strings. */
async function wires(probe: EngineProbe, graph = G): Promise<string[]> {
  const edges = rec(await probe.docGet(`/graphs/${graph}/edges`));
  return Object.values(edges).map((e) => {
    const r = rec(e);
    const from = rec(r['from']);
    const to = rec(r['to']);
    const port = rec(to['port']);
    const key = Object.values(port)[0];
    return `${String(from['node'])}→${String(to['node'])}:${String(key)}`;
  });
}

/** A document value, or `null` while the path does not exist yet (a param still at its default). */
async function docValue(probe: EngineProbe, path: string): Promise<unknown> {
  try {
    return await probe.docGet(path);
  } catch {
    return null;
  }
}

/** The node ids of graph `G` on the engine. */
async function nodeIds(probe: EngineProbe): Promise<string[]> {
  return Object.keys(rec(await probe.docGet(`/graphs/${G}/nodes`)));
}

/** Share of a thumbnail's pixels that are lit (a channel at 48 or more). */
async function litShare(thumb: Locator): Promise<number> {
  const img = decodePng(new Uint8Array(await thumb.screenshot()));
  let lit = 0;
  const n = img.width * img.height;
  for (let i = 0; i < n; i++) {
    if (Math.max(img.rgb[i * 3] ?? 0, img.rgb[i * 3 + 1] ?? 0, img.rgb[i * 3 + 2] ?? 0) >= 48) lit++;
  }
  return n === 0 ? 0 : lit / n;
}

/** Sum of the latest master frame's channel bytes (null before the first frame). */
const masterSum = (probe: EngineProbe): number | null => probe.frame?.sum ?? null;

/**
 * Sum over the roofline's pixels (the first 300): only "Rainbow chase" lights them; the matrix
 * also gets "Matrix sparkle" (app.spec.ts).
 */
const roofSum = (probe: EngineProbe): number | null => {
  const f = probe.frame;
  return f?.count === FIRST_LIGHT_PIXELS ? sumRange(f, 0, 300) : null;
};

/** Opens First Light's "Rainbow chase" track graph from Perform (track pick → Content). */
async function openTrackGraph(page: Page): Promise<void> {
  await page.keyboard.press('Control+3');
  await page
    .getByRole('region', { name: 'Tracks' })
    .getByRole('button', { name: /^Rainbow chase/ })
    .click();
  await page.keyboard.press('Control+2');
  await expect(canvasOf(page)).toBeVisible();
}

test.describe.configure({ timeout: 180_000 });

test('track graph from Perform: palette + auto converter, params of five kinds, live thumbnails, output, undo/redo', async ({
  page,
  engine,
  probe,
}) => {
  const errors = trackErrors(page);
  await openStudio(page, engine);
  await openTrackGraph(page);

  // The graph the track plays, on the track's clip instance.
  const path = page.getByRole('navigation', { name: 'Graph path' });
  await expect(path).toContainText('Rainbow chase');
  await expect(path.getByText('Clip instance')).toBeVisible();
  await expect(page.getByText('4 nodes · 3 wires · Content')).toBeVisible();
  // The compiler's own converter on the output wire is shown as a glyph.
  await expect(
    page.getByRole('button', { name: /^Converter Rasterize on wire Chase over rainbow out → Out in/ }),
  ).toBeVisible();

  // Live thumbnails (node_tap streams): lit pixels from the engine (VD-5: light is the content).
  const rainbowThumb = card(page, 'Rainbow').getByRole('img', { name: 'Rainbow preview' });
  await expect(rainbowThumb).toHaveAttribute('data-thumb-state', 'live', { timeout: 15_000 });
  await expect(card(page, 'Chase').getByRole('img', { name: 'Chase preview' })).toHaveAttribute(
    'data-thumb-state',
    'live',
  );
  // (Element screenshots are slow under software rendering: a generous poll.)
  await expect
    .poll(() => litShare(rainbowThumb), { message: 'the Rainbow thumbnail shows light', timeout: 45_000 })
    .toBeGreaterThan(0.002);

  await expect.poll(() => masterSum(probe), { message: 'the engine renders the track' }).toBeGreaterThan(0);

  // Palette → ghost → solid, wired from Rainbow's output: Field<Color> → Frame needs Rasterize.
  await selectNode(page, 'Rainbow');
  await canvasOf(page).focus();
  await page.keyboard.press('Tab');
  const pal = page.getByRole('dialog', { name: /^Add (a )?node/ });
  await pal.getByRole('combobox', { name: 'Search nodes' }).fill('blur');
  await expect(page.locator('[data-ghost="lux.fx.blur@1"]')).toBeVisible();
  await page.keyboard.press('Enter');
  await expect(pal).toHaveCount(0);
  await expect(card(page, 'Blur')).toBeVisible();
  const blur = (await card(page, 'Blur').getAttribute('data-node')) ?? '';
  expect(blur).not.toBe('');
  expect(await probe.docGet(nodePath(blur, '/ty'))).toBe('lux.fx.blur@1');
  await expect.poll(() => wires(probe)).toContain(`${RAINBOW}→${blur}:in`);
  await expect(page.getByRole('button', { name: /^Converter Rasterize on wire Rainbow out → Blur in/ })).toContainText(
    '▦',
  );

  // Blur's output (a Frame) straight into the track output, wired by pointer: it replaces the
  // blend's rasterized wire there (an input takes one wire).
  await dragWire(page, page.locator(`[data-port="${blur}|out|out"]`), page.locator(`[data-port="${OUT}|in|in"]`));
  await expect.poll(() => wires(probe)).toContain(`${blur}→${OUT}:in`);
  expect(await wires(probe)).not.toContain(`${BLEND}→${OUT}:in`);
  const diagnostics = async (): Promise<string[]> => {
    const r = rec(await probe.call('graph.diagnostics', { graph: G }));
    const list = Array.isArray(r['diagnostics']) ? (r['diagnostics'] as unknown[]) : [];
    return list
      .map((d) => rec(rec(d)['diagnostic']))
      .filter((d) => d['severity'] === 'Error')
      .map((d) => String(d['code']));
  };
  await expect.poll(diagnostics, { message: 'the edited graph compiles without errors' }).toEqual([]);

  // Params of five kinds through the inspector; each lands on the engine.
  // int (Blur radius, structural): typed into the value field.
  await selectNode(page, 'Blur');
  const radius = inspector(page).getByRole('spinbutton', { name: 'Radius' });
  await radius.focus();
  await radius.press('Enter');
  await inspector(page).getByRole('textbox', { name: 'Radius value' }).fill('8');
  await page.keyboard.press('Enter');
  await expect.poll(() => docValue(probe, nodePath(blur, '/params/radius'))).toBe(8);

  // bool + colour (Chase).
  await selectNode(page, 'Chase');
  await inspector(page).getByRole('button', { name: 'Beat sync' }).click();
  await expect.poll(() => docValue(probe, nodePath(CHASE, '/params/sync'))).toBe(true);
  const swatch = inspector(page).getByRole('button', { name: /^Colour: / });
  await swatch.click();
  await expect(swatch).toHaveAttribute('aria-expanded', 'true');
  const lightness = page.getByRole('slider', { name: /Lightness/i }).first();
  await lightness.focus();
  await lightness.press('Home');
  await page.keyboard.press('Escape');
  await expect
    .poll(
      async () => {
        const c = await docValue(probe, nodePath(CHASE, '/params/color'));
        return Array.isArray(c) ? Math.max(...c.slice(0, 3).map(Number)) : -1;
      },
      { message: 'the chase colour goes dark' },
    )
    .toBeLessThan(0.05);

  // enum + float (Blend, now off the output path), then Rainbow intensity to 0 → the
  // roofline (lit by this track alone) goes black.
  await selectNode(page, 'Chase over rainbow');
  await inspector(page).getByRole('radio', { name: 'Add' }).click();
  await expect.poll(() => docValue(probe, nodePath(BLEND, '/params/mode'))).toBe('add');
  const opacity = inspector(page).getByRole('slider', { name: 'Opacity' });
  await opacity.focus();
  await opacity.press('Home');
  await expect.poll(() => docValue(probe, nodePath(BLEND, '/params/opacity'))).toBe(0);
  await selectNode(page, 'Rainbow');
  const intensity = inspector(page).getByRole('slider', { name: 'Intensity' });
  await intensity.focus();
  await intensity.press('Home');
  await expect.poll(() => docValue(probe, nodePath(RAINBOW, '/params/intensity'))).toBe(0);
  await expect.poll(() => roofSum(probe), { message: 'the output goes black' }).toBe(0);

  // Undo (the intensity edit) brings the light back; redo takes it away again.
  const history = page.getByRole('region', { name: 'Bottom panels' });
  await history.getByRole('button', { name: 'Undo', exact: true }).click();
  await expect.poll(() => docValue(probe, nodePath(RAINBOW, '/params/intensity'))).toBe(0.6);
  await expect.poll(() => roofSum(probe), { message: 'undo relights the output' }).toBeGreaterThan(0);
  await history.getByRole('button', { name: 'Redo', exact: true }).click();
  await expect.poll(() => docValue(probe, nodePath(RAINBOW, '/params/intensity'))).toBe(0);
  await expect.poll(() => roofSum(probe), { message: 'redo darkens it again' }).toBe(0);
  expect(errors).toEqual([]);
});

test('subgraph enter/edit/exit, graph preset save + recall, save, reopen and engine restart', async ({
  page,
  engine,
  probe,
}) => {
  const errors = trackErrors(page);
  await openStudio(page, engine);
  await openTrackGraph(page);
  await expect.poll(() => masterSum(probe)).toBeGreaterThan(0);

  // Group Chase into an inline subgraph (Mod+G): one host node replaces it, the output still lights.
  await selectNode(page, 'Chase');
  await canvasOf(page).focus();
  await page.keyboard.press('Control+g');
  await expect.poll(() => nodeIds(probe), { message: 'Chase moved into a host node' }).not.toContain(CHASE);
  const ids = await nodeIds(probe);
  const host = ids.find((id) => ![RAINBOW, BLEND, OUT].includes(id)) ?? '';
  const hostDoc = rec(await probe.docGet(nodePath(host)));
  expect(hostDoc['subgraph']).toBeTruthy();
  await expect.poll(() => masterSum(probe), { message: 'the grouped graph still renders' }).toBeGreaterThan(0);

  // Enter (Enter on the selected host), edit the inner Chase, exit through the breadcrumb.
  const hostCard = page.locator(`[aria-roledescription="node"][data-node="${host}"]`);
  await hostCard.click({ position: { x: 24, y: 6 } });
  await canvasOf(page).focus();
  await page.keyboard.press('Enter');
  const path = page.getByRole('navigation', { name: 'Graph path' });
  await expect(path.getByRole('button', { name: /\(subgraph\)$/ })).toHaveAttribute('aria-current', 'page');
  await expect(card(page, 'Chase')).toBeVisible();
  await selectNode(page, 'Chase');
  const width = inspector(page).getByRole('slider', { name: 'Width' });
  await width.focus();
  await width.press('Home');
  await expect
    .poll(async () => JSON.stringify(await probe.docGet(nodePath(host))), { message: 'the inner Chase width is 0' })
    .toMatch(/"width":0(\.0)?[,}]/);
  await path.getByRole('button', { name: 'Rainbow chase', exact: true }).click();
  await expect(path.getByRole('button', { name: /\(subgraph\)$/ })).toHaveCount(0);
  await expect(hostCard).toBeVisible();

  // A graph preset of every param, then a change, then recall: the saved value returns.
  await page.getByRole('button', { name: 'Save current values as a preset' }).click();
  const dialog = page.getByRole('dialog', { name: 'Save preset' });
  await dialog.getByRole('textbox', { name: 'Name' }).fill('Warm');
  await dialog.getByRole('radio', { name: 'All params' }).click();
  await dialog.getByRole('button', { name: 'Save' }).click();
  await expect(dialog).toHaveCount(0);
  const pad = page.getByRole('button', { name: /^Recall preset Warm/ });
  await expect(pad).toBeVisible();
  await selectNode(page, 'Chase over rainbow');
  const opacity = inspector(page).getByRole('slider', { name: 'Opacity' });
  await opacity.focus();
  await opacity.press('Home');
  await expect.poll(() => docValue(probe, nodePath(BLEND, '/params/opacity'))).toBe(0);
  await pad.click();
  await expect.poll(() => docValue(probe, nodePath(BLEND, '/params/opacity'))).toBe(0.8);

  // Save: the subgraph and the preset land in the graph file.
  await expect(projectButton(page)).toHaveAccessibleName('Project: First Light (unsaved changes)');
  await page.keyboard.press('Control+s');
  await expect(projectButton(page)).toHaveAccessibleName('Project: First Light');
  const file = JSON.parse(readFileSync(join(engine.project, `content/graphs/${G}.json`), 'utf8')) as Rec;
  expect(Object.keys(rec(file['nodes']))).toContain(host);
  expect(JSON.stringify(file['presets'])).toContain('Warm');

  // An unsaved edit, then reopen from disk: the saved graph returns, the edit is gone.
  await selectNode(page, 'Rainbow');
  await page.getByRole('button', { name: 'Bypass Rainbow' }).first().click();
  await expect.poll(() => docValue(probe, nodePath(RAINBOW, '/bypass'))).toBe(true);
  await palette(page, 'Open project');
  const open = page.getByRole('dialog', { name: 'Open project' });
  await open.getByLabel('Project path on the engine').fill(engine.project);
  await open.getByRole('button', { name: 'Open' }).click();
  await expect(open).toHaveCount(0);
  await expect.poll(() => docValue(probe, nodePath(RAINBOW, '/bypass'))).toBe(false);
  await page.keyboard.press('Control+2');
  await expect(canvasOf(page)).toBeVisible();
  await expect(page.locator(`[aria-roledescription="node"][data-node="${host}"]`)).toBeVisible();
  await expect(page.getByRole('button', { name: /^Recall preset Warm/ })).toBeVisible();

  // Restart the engine under the open editor: it reconnects to the saved graph, and the
  // thumbnails are live again (their taps reopen on the new engine).
  const exit = await engine.stop('SIGTERM');
  expect(exit.code).toBe(0);
  await expect(reconnectBanner(page)).toBeVisible({ timeout: 15_000 });
  await engine.relaunch();
  await expectLive(page, 30_000);
  await expect(canvasOf(page)).toBeVisible();
  await expect(page.locator(`[aria-roledescription="node"][data-node="${host}"]`)).toBeVisible();
  await expect(card(page, 'Rainbow').getByRole('img', { name: 'Rainbow preview' })).toHaveAttribute(
    'data-thumb-state',
    'live',
    { timeout: 20_000 },
  );
  const after = await EngineProbe.connect(engine);
  try {
    expect(rec(await after.docGet(nodePath(host)))['subgraph']).toBeTruthy();
    await expect
      .poll(() => masterSum(after), { message: 'the relaunched engine renders the saved graph' })
      .toBeGreaterThan(0);
    expect(after.errors).toEqual([]);
  } finally {
    after.close();
  }
  // The restart's refused reconnect attempts are expected; nothing else may error.
  expect(
    errors.filter((e) => !/WebSocket connection to .* failed|ERR_CONNECTION_REFUSED|Failed to load resource/.test(e)),
  ).toEqual([]);
});
