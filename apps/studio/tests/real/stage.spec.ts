import { readFileSync } from 'node:fs';
import { join } from 'node:path';

import { type Locator, type Page } from '@playwright/test';

import { FIRST_LIGHT_PIXELS } from './fixtures/engine';
import { decodePng } from './fixtures/png';
import { type EngineProbe } from './fixtures/probe';
import { expect, openStudio, palette, projectButton, test, trackErrors, undoHistory } from './fixtures/test';

/**
 * The stage editor against the real engine (07 §5, 03 §18, M1c-frontend §23.2):
 * the Stage mode reads the engine's project, its live preview draws the
 * engine's decimated pixel stream on the engine's pixel geometry, and its
 * edits go through `StageCommand`s:
 *
 * - a transform edit is a geometry-only change: the engine's geometry
 *   version moves, its topology version and pixel count do not, and the
 *   preview keeps streaming without a remap;
 * - a node-count edit is a topology change: the engine recompiles the stage,
 *   the pixel stream and the preview remap to the new count;
 * - both undo and redo as single history entries, save to `stage/props.json`,
 *   and come back when the project is reopened.
 */

const ROOFLINE = '01JFG000000000000000PR0001';
const ROOF_Y = `/stage/props/${ROOFLINE}/transform/translation/1`;
const ROOF_NODES = `/stage/props/${ROOFLINE}/model/nodes`;
const ROOFLINE_NODES = 300;

interface Layout {
  readonly topo: number;
  readonly geom: number;
  readonly roofLen: number;
  readonly roofMinY: number;
}

/** The engine's own view of the stage (`stage.emitters`, B1). */
async function layout(probe: EngineProbe): Promise<Layout> {
  const r = (await probe.call('stage.emitters', {})) as {
    topo_version: number;
    geom_version: number;
    emitters: { prop: string | null; len: number; bounds_min: number[] }[];
  };
  const roof = r.emitters.find((e) => e.prop === ROOFLINE);
  if (roof === undefined) throw new Error('stage.emitters: no Roofline emitter');
  return { topo: r.topo_version, geom: r.geom_version, roofLen: roof.len, roofMinY: roof.bounds_min[1] ?? NaN };
}

const viewport = (page: Page): Locator => page.getByRole('application', { name: 'Stage viewport' });
const tree = (page: Page): Locator => page.getByRole('tree', { name: 'Props by assembly' });

/** Types a value into a design-system value field (Enter opens typing, Enter commits). */
async function typeValue(page: Page, field: Locator, value: string): Promise<void> {
  await field.focus();
  await field.press('Enter');
  await page.keyboard.press('Control+a');
  await page.keyboard.type(value);
  await page.keyboard.press('Enter');
}

/** Ctrl+Z / Ctrl+Shift+Z with the focus on the viewport (outside any text field). */
async function historyKey(page: Page, key: 'Control+z' | 'Control+Shift+z'): Promise<void> {
  await viewport(page).focus();
  await page.keyboard.press(key);
}

test('stage edits: geometry fast path, topology remap, undo/redo, save and reopen', async ({ page, engine, probe }) => {
  const errors = trackErrors(page);
  await openStudio(page, engine, 'stage');
  const vp = viewport(page);
  await expect(vp.getByText('Live', { exact: true })).toBeVisible({ timeout: 20_000 });
  await expect(vp.getByText(`${FIRST_LIGHT_PIXELS.toLocaleString('en-US')} px`)).toBeVisible();
  await expect(tree(page).getByRole('treeitem')).toHaveCount(2);

  const start = await layout(probe);
  expect(start.roofLen).toBe(ROOFLINE_NODES);
  await expect(vp).toHaveAttribute('data-topo', String(start.topo));
  await expect(vp).toHaveAttribute('data-geom', String(start.geom));

  // Geometry: move the roofline up by half a metre from the inspector.
  await tree(page)
    .getByRole('treeitem', { name: /^Roofline/ })
    .click();
  await expect(page.getByLabel('Prop name')).toHaveValue('Roofline');
  await typeValue(page, page.getByRole('spinbutton', { name: 'Position Y' }), '3.5');
  await expect.poll(() => probe.docGet(ROOF_Y), { message: 'the engine applies the transform' }).toBe(3.5);
  await expect
    .poll(async () => (await layout(probe)).geom, { message: 'a geometry-only recompile' })
    .not.toBe(start.geom);
  const moved = await layout(probe);
  expect(moved.topo, 'a transform never changes the topology').toBe(start.topo);
  expect(moved.roofMinY).toBeCloseTo(3.5, 3);
  // The preview takes the new geometry on the fast path: same topology, same pixel count, still live.
  await expect(vp).toHaveAttribute('data-geom', String(moved.geom));
  await expect(vp).toHaveAttribute('data-topo', String(start.topo));
  await expect(vp.getByText(`${FIRST_LIGHT_PIXELS.toLocaleString('en-US')} px`)).toBeVisible();
  await expect(vp.getByText('Live', { exact: true })).toBeVisible();
  expect(probe.frame?.count).toBe(FIRST_LIGHT_PIXELS);

  // Topology: 300 → 200 roofline nodes. The engine recompiles and the stream remaps.
  const remapped = FIRST_LIGHT_PIXELS - 100;
  await typeValue(page, page.getByRole('spinbutton', { name: 'Nodes' }), '200');
  await expect.poll(() => probe.docGet(ROOF_NODES)).toBe(200);
  await expect.poll(() => probe.frame?.count, { message: 'the engine renders the new pixel count' }).toBe(remapped);
  const topo = await layout(probe);
  expect(topo.topo).not.toBe(start.topo);
  expect(topo.roofLen).toBe(200);
  await expect(vp).toHaveAttribute('data-topo', String(topo.topo));
  await expect(vp.getByText(`${remapped.toLocaleString('en-US')} px`)).toBeVisible();
  await expect(tree(page).getByRole('treeitem', { name: /^Roofline 1 · 200/ })).toBeVisible();
  await expect(vp.getByText('Live', { exact: true })).toBeVisible();

  // One history entry per edit; undo and redo reach the engine and remap back and forth.
  await palette(page, 'Show History panel');
  await expect(undoHistory(page)).toHaveCount(2);
  const redo = page.getByRole('list', { name: 'Undo history' }).getByRole('button', { name: /^Redo to / });
  await historyKey(page, 'Control+z');
  await expect(redo).toHaveCount(1);
  await expect.poll(() => probe.docGet(ROOF_NODES)).toBe(ROOFLINE_NODES);
  await expect.poll(() => probe.frame?.count).toBe(FIRST_LIGHT_PIXELS);
  await expect(vp.getByText(`${FIRST_LIGHT_PIXELS.toLocaleString('en-US')} px`)).toBeVisible();
  await expect(page.getByRole('spinbutton', { name: 'Nodes' })).toHaveAttribute('aria-valuenow', '300');
  await historyKey(page, 'Control+Shift+z');
  await expect(redo).toHaveCount(0);
  await expect.poll(() => probe.docGet(ROOF_NODES)).toBe(200);
  await expect.poll(() => probe.frame?.count).toBe(remapped);
  expect(await probe.docGet(ROOF_Y)).toBe(3.5);

  // Save: both edits land in the project files.
  await expect(projectButton(page)).toHaveAccessibleName('Project: First Light (unsaved changes)');
  await page.keyboard.press('Control+s');
  await expect(projectButton(page)).toHaveAccessibleName('Project: First Light');
  const saved = JSON.parse(readFileSync(join(engine.project, 'stage/props.json'), 'utf8')) as {
    props: { id: string; model: { nodes?: number }; transform: { translation: number[] } }[];
  };
  const roof = saved.props.find((p) => p.id === ROOFLINE);
  expect(roof?.model.nodes).toBe(200);
  expect(roof?.transform.translation[1]).toBe(3.5);

  // An unsaved edit, then reopen from disk: the saved stage returns with a fresh history.
  await typeValue(page, page.getByRole('spinbutton', { name: 'Nodes' }), '120');
  await expect.poll(() => probe.frame?.count).toBe(FIRST_LIGHT_PIXELS - 180);
  await palette(page, 'Open project');
  const dialog = page.getByRole('dialog', { name: 'Open project' });
  await dialog.getByLabel('Project path on the engine').fill(engine.project);
  await dialog.getByRole('button', { name: 'Open' }).click();
  await expect(dialog).toHaveCount(0);
  await expect
    .poll(() => probe.frame?.count, { message: 'the reopened project renders 200 roof nodes' })
    .toBe(remapped);
  await expect(tree(page).getByRole('treeitem', { name: /^Roofline 1 · 200/ })).toBeVisible();
  await expect(vp.getByText(`${remapped.toLocaleString('en-US')} px`)).toBeVisible();
  await expect(page.getByRole('list', { name: 'Undo history' })).toHaveCount(0);
  expect(errors).toEqual([]);
});

/** Share of the viewport's rendered pixels that glow (a channel at half level or more). */
async function viewportGlow(page: Page): Promise<number> {
  const shot = await page.locator('canvas[data-viewport]').first().screenshot();
  const img = decodePng(new Uint8Array(shot));
  let glowing = 0;
  const n = img.width * img.height;
  for (let i = 0; i < n; i++) {
    if (Math.max(img.rgb[i * 3] ?? 0, img.rgb[i * 3 + 1] ?? 0, img.rgb[i * 3 + 2] ?? 0) >= 128) glowing++;
  }
  return glowing / n;
}

test('the 3D preview draws the engine’s live pixels', async ({ page, engine, probe }) => {
  const errors = trackErrors(page);
  await openStudio(page, engine, 'stage');
  const vp = viewport(page);
  await expect(vp.getByText('Live', { exact: true })).toBeVisible({ timeout: 20_000 });
  await expect(vp.getByText('WebGL2')).toBeVisible();
  await expect.poll(() => probe.brightness ?? 0).toBeGreaterThan(0);
  await expect
    .poll(() => viewportGlow(page), { message: 'the lit show is visible in the viewport' })
    .toBeGreaterThan(0.002);
  const lit = await viewportGlow(page);

  // Mute both tracks in Perform: the engine renders black. Back in Stage (the viewport is
  // mounted again and takes the still-open stream within its close grace), the LEDs are dark.
  await page.keyboard.press('Control+3');
  for (const track of ['Rainbow chase', 'Matrix sparkle']) {
    await page.getByRole('button', { name: `Mute ${track}` }).click();
  }
  await expect.poll(() => probe.brightness).toBe(0);
  await page.keyboard.press('Control+1');
  await expect(viewport(page).getByText('Live', { exact: true })).toBeVisible({ timeout: 20_000 });
  await expect.poll(() => viewportGlow(page), { message: 'dark LEDs darken the viewport' }).toBeLessThan(lit * 0.1);
  expect(errors).toEqual([]);
});

/**
 * The page position (CSS px) of the viewport's brightest rendered pixel, away from the
 * status chips along its top and bottom edges (the element screenshot includes them).
 */
async function brightestPoint(page: Page): Promise<{ x: number; y: number }> {
  const canvas = page.locator('canvas[data-viewport]').first();
  const box = await canvas.boundingBox();
  if (box === null) throw new Error('the viewport canvas has no layout box');
  const img = decodePng(new Uint8Array(await canvas.screenshot()));
  let best = -1;
  let at = 0;
  const margin = Math.floor(img.height * 0.15);
  for (let i = margin * img.width; i < (img.height - margin) * img.width; i++) {
    const v = (img.rgb[i * 3] ?? 0) + (img.rgb[i * 3 + 1] ?? 0) + (img.rgb[i * 3 + 2] ?? 0);
    if (v > best) {
      best = v;
      at = i;
    }
  }
  return {
    x: box.x + ((at % img.width) + 0.5) * (box.width / img.width),
    y: box.y + (Math.floor(at / img.width) + 0.5) * (box.height / img.height),
  };
}

const pixelCount = (page: Page, n: number): Locator =>
  viewport(page).getByText(`${n.toLocaleString('en-US')} px`, { exact: true });

test('click-to-address, engine-resolved selections, an engine-compiled canvas, place and delete a prop', async ({
  page,
  engine,
  probe,
}) => {
  const errors = trackErrors(page);
  await openStudio(page, engine, 'stage');
  const vp = viewport(page);
  await expect(vp.getByText('Live', { exact: true })).toBeVisible({ timeout: 20_000 });

  // Click-to-address (09 C.4): clicking a lit LED selects its prop and the engine's patch
  // service answers where that pixel goes on the wire (patch.lookup).
  await expect.poll(() => viewportGlow(page)).toBeGreaterThan(0.002);
  const lit = await brightestPoint(page);
  await page.mouse.click(lit.x, lit.y);
  const address = vp.getByRole('region', { name: 'Pixel address' });
  await expect(address).toContainText(/(Roofline|Matrix) · pixel \d+/);
  await expect(address).toContainText(/U\d+ ch \d+/);
  await expect(tree(page).getByRole('treeitem', { selected: true })).toHaveCount(1);

  // The selection builder: the engine resolves the query (stage.selection.resolve, B3) and
  // reports parse errors with their column; saving it as a group is a document edit.
  await page.getByRole('button', { name: 'Select by query…' }).click();
  const query = page.getByRole('combobox', { name: 'Selection query' });
  await query.fill('tag:matrix |');
  await expect(page.getByRole('alert')).toContainText('Column');
  await query.fill('tag:matrix | tag:roofline');
  await expect(page.getByRole('alert')).toHaveCount(0);
  await expect(page.getByText('2 props', { exact: true })).toBeVisible();
  await query.press('Enter');
  await expect(tree(page).getByRole('treeitem', { selected: true })).toHaveCount(2);
  await query.fill('tag:matrix');
  await expect(page.getByText('1 props', { exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Save as group' }).click();
  await expect
    .poll(async () => Object.keys((await probe.docGet('/stage/groups')) as Record<string, unknown>).length)
    .toBe(1);
  await page.keyboard.press('Escape');

  // A canvas added from the Canvases panel is compiled by the engine (stage.canvases, B4)
  // and opens in its 2D view.
  await page.getByRole('button', { name: 'Add', exact: true }).click();
  const canvases = page.getByRole('list', { name: 'Canvases' });
  await expect(canvases).toContainText('Canvas 1');
  await expect
    .poll(async () => ((await probe.call('stage.canvases', {})) as { canvases: unknown[] }).canvases.length, {
      message: 'the engine compiles the new canvas',
    })
    .toBe(1);
  await canvases.getByRole('button', { name: /Canvas 1/ }).dblclick();
  await expect(page.getByRole('group', { name: 'Canvas Canvas 1' })).toBeVisible();
  await page.getByRole('button', { name: 'Back to 3D' }).click();
  await expect(vp.getByText('Live', { exact: true })).toBeVisible({ timeout: 20_000 });

  // Place a prop with the place tool: a topology change the engine renders (more pixels),
  // then Delete removes it again.
  await page.getByRole('button', { name: 'Place prop' }).click();
  const box = await vp.boundingBox();
  if (box === null) throw new Error('the viewport has no layout box');
  await page.mouse.click(box.x + box.width * 0.5, box.y + box.height * 0.8);
  await expect(tree(page).getByRole('treeitem')).toHaveCount(3);
  await expect
    .poll(() => probe.frame?.count ?? 0, { message: 'the engine renders the placed prop' })
    .toBeGreaterThan(FIRST_LIGHT_PIXELS);
  const placed = probe.frame?.count ?? 0;
  await expect(pixelCount(page, placed)).toBeVisible();
  await vp.focus();
  await page.keyboard.press('Delete');
  await expect(tree(page).getByRole('treeitem')).toHaveCount(2);
  await expect.poll(() => probe.frame?.count).toBe(FIRST_LIGHT_PIXELS);
  await expect(pixelCount(page, FIRST_LIGHT_PIXELS)).toBeVisible();
  expect(errors).toEqual([]);
});
