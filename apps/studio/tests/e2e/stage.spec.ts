/**
 * Stage scenarios (docs/dev/M1c-frontend.md §23.2) against the mock engine:
 * the real build, the real viewport worker (WebGL2 on SwiftShader in the
 * pinned image) and the real WebSocket protocol.
 *
 * Owner: stage agent.
 */

import { readFile } from 'node:fs/promises';

import { type Browser, expect, type Locator, type Page, test as base } from '@playwright/test';

import { type MockEngineServer, startMockEngineServer } from './fixtures/mockEngineServer';

const test = base.extend<{ engine: MockEngineServer }>({
  // eslint-disable-next-line no-empty-pattern -- Playwright fixtures take their dependencies as a destructured object.
  engine: async ({}, use) => {
    const server = await startMockEngineServer();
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

async function openStage(page: Page, engine: MockEngineServer): Promise<void> {
  await page.goto('/stage');
  await page.getByRole('textbox', { name: 'Engine address' }).fill(engine.url);
  await page.getByRole('button', { name: 'Connect' }).click();
  await page.getByLabel('Or an access token').fill('test-token');
  await page.getByRole('button', { name: 'Use token' }).click();
  await expect(page.getByRole('heading', { name: 'Stage' })).toBeVisible();
  await expect(page.getByRole('tree', { name: 'Props by assembly' })).toBeVisible();
}

function props(page: Page): Locator {
  return page.getByRole('tree', { name: 'Props by assembly' });
}

function propCount(engine: MockEngineServer): number {
  const v = engine.m1a.engine.getAt('/stage/props');
  return typeof v === 'object' && v !== null ? Object.keys(v).length : 0;
}

/** A power model on the demo stage: the Truss port (c1 port 1) on a zone of an enabled PSU. */
function addPower(engine: MockEngineServer): void {
  engine.m1a.engine.injectPatch([
    {
      op: 'add',
      path: '/stage/power',
      value: {
        psus: [{ id: 'psu1', name: 'Roof PSU', voltage_v: 5, rated_a: 10, derate: 0.8, enabled: true }],
        zones: [{ id: 'z1', name: 'Roof', psu: 'psu1', max_a: null }],
        global_cap_a: null,
        policy_default: 'Proportional',
        attack_ms: 0,
        release_ms: 500,
      },
    },
    { op: 'add', path: '/stage/controllers/c1/ports/0/output', value: { zone: 'z1' } },
  ]);
}

/** The roof PSU limits, then sustains it (`PowerLimiting{psu}` health issue). */
function limitPower(engine: MockEngineServer): void {
  engine.m1a.engine.setPowerMeters([{ psu: 'psu1', est_a: 12, out_a: 8, gain_min: 0.6, limiting: true, est_w: 60 }]);
  engine.m1a.engine.setStatus({ health_issues: [{ kind: 'power_limiting', psu: 'psu1', since_ms: 1 }] });
}

test('selects a prop, edits its transform as one undo entry and undoes it', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await openStage(page, engine);
  await props(page).getByRole('treeitem', { name: /Truss/ }).click();
  await expect(page.getByLabel('Prop name')).toHaveValue('Truss');

  const before = engine.m1a.undoLabels().length;
  const x = page.getByRole('spinbutton', { name: 'Position X' });
  await x.focus();
  await page.keyboard.press('ArrowUp');
  await page.keyboard.press('ArrowUp');
  await expect.poll(() => engine.m1a.engine.getAt('/stage/props/p1/transform/translation/0')).toBeCloseTo(0.02, 4);
  // Each key press is its own gesture; no extra entries from streaming.
  await expect.poll(() => engine.m1a.undoLabels().length).toBe(before + 2);

  await page.getByLabel('Prop name').fill('Main truss');
  await page.getByLabel('Prop name').press('Enter');
  await expect(props(page).getByRole('treeitem', { name: /Main truss/ })).toBeVisible();
  expect(engine.m1a.undoLabels().at(-1)).toBe('Rename prop');

  // Undo is offered once the engine's undo state has arrived (the History panel lists the entry).
  await page.getByRole('tab', { name: 'History' }).click();
  await expect(page.getByText('Rename prop').first()).toBeVisible();
  await page.getByRole('application', { name: 'Stage viewport' }).focus();
  await page.keyboard.press('Control+z');
  await expect(props(page).getByRole('treeitem', { name: /^Truss/ })).toBeVisible();
  expect(errors).toEqual([]);
});

test('places a prop with the place tool and deletes it from the keyboard', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await openStage(page, engine);
  const before = propCount(engine);
  await page.getByRole('button', { name: 'Place prop' }).click();
  await expect(page.getByRole('combobox', { name: 'Model to place' })).toBeVisible();
  const vp = page.getByRole('application', { name: 'Stage viewport' });
  const box = await vp.boundingBox();
  if (box === null) throw new Error('viewport has no box');
  await page.mouse.click(box.x + box.width * 0.5, box.y + box.height * 0.7);
  await expect.poll(() => propCount(engine)).toBe(before + 1);
  await expect(props(page).getByRole('treeitem')).toHaveCount(before + 1);

  // The new prop is selected: Delete removes it again.
  await vp.focus();
  await page.keyboard.press('Delete');
  await expect.poll(() => propCount(engine)).toBe(before);
  expect(errors).toEqual([]);
});

test('placing the same model twice gives the second prop a free name', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await openStage(page, engine);
  const before = propCount(engine);
  const vp = page.getByRole('application', { name: 'Stage viewport' });
  const box = await vp.boundingBox();
  if (box === null) throw new Error('viewport has no box');
  for (const fx of [0.4, 0.6]) {
    await page.getByRole('button', { name: 'Place prop' }).click();
    await page.getByRole('combobox', { name: 'Model to place' }).selectOption({ label: 'Star' });
    await page.mouse.click(box.x + box.width * fx, box.y + box.height * 0.7);
  }
  // The engine refuses a second prop named "Star" (names are unique, ignoring case).
  await expect.poll(() => propCount(engine)).toBe(before + 2);
  const names = Object.values(engine.m1a.engine.getAt('/stage/props') as Record<string, { name: string }>).map(
    (p) => p.name,
  );
  expect(names.filter((n) => n === 'Star' || n === 'Star 2').sort()).toEqual(['Star', 'Star 2']);
  expect(errors).toEqual([]);
});

test('the wiring and label overlays draw over the 3D view', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await openStage(page, engine);
  const vp = page.getByRole('application', { name: 'Stage viewport' });
  // The engine's pixel geometry is loaded (the pixel-count chip).
  await expect(vp.getByText('50 px', { exact: true })).toBeVisible({ timeout: 20_000 });
  await props(page).getByRole('treeitem', { name: /Truss/ }).click();
  await expect(vp.locator('[data-wiring]')).toHaveCount(0);
  await page.getByRole('button', { name: 'Show wiring' }).click();
  // The selected prop's wire path, with its IN and END markers.
  const wire = vp.locator('[data-wiring]');
  await expect(wire).toHaveCount(1);
  await expect(wire.locator('text')).toHaveText(['IN', 'END']);
  await page.getByRole('button', { name: 'Show labels' }).click();
  await expect(vp.locator('svg text', { hasText: 'Truss' })).toHaveCount(1);
  await page.getByRole('button', { name: 'Show wiring' }).click();
  await expect(wire).toHaveCount(0);
  expect(errors).toEqual([]);
});

test('draws a polyline by clicking points and finishing with Enter', async ({ page, engine }) => {
  await openStage(page, engine);
  const before = propCount(engine);
  await page.getByRole('button', { name: 'Draw polyline' }).click();
  const vp = page.getByRole('application', { name: 'Stage viewport' });
  const box = await vp.boundingBox();
  if (box === null) throw new Error('viewport has no box');
  for (const [fx, fy] of [
    [0.35, 0.7],
    [0.5, 0.75],
    [0.65, 0.7],
  ] as const) {
    await page.mouse.click(box.x + box.width * fx, box.y + box.height * fy);
  }
  await vp.focus();
  await page.keyboard.press('Enter');
  await expect.poll(() => propCount(engine)).toBe(before + 1);
});

test('the selection builder reports errors inline and selects matches', async ({ page, engine }) => {
  await openStage(page, engine);
  await page.getByRole('button', { name: 'Select by query…' }).click();
  const q = page.getByRole('combobox', { name: 'Selection query' });
  await q.fill('tag:roof &');
  await expect(page.getByRole('alert')).toContainText('Column 11');
  await q.fill('prop:"Truss"');
  await expect(page.getByRole('alert')).toHaveCount(0);
  await expect(page.getByText('1 props', { exact: true })).toBeVisible();
  await q.press('Enter');
  await expect(props(page).getByRole('treeitem', { name: /Truss/ })).toHaveAttribute('aria-selected', 'true');
});

test('adds a canvas, opens it in 2D and goes back to 3D', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await openStage(page, engine);
  await page.getByRole('button', { name: 'Add', exact: true }).click();
  await expect(page.getByRole('list', { name: 'Canvases' })).toContainText('Canvas 1');
  await page
    .getByRole('list', { name: 'Canvases' })
    .getByRole('button', { name: /Canvas 1/ })
    .dblclick();
  await expect(page.getByRole('group', { name: 'Canvas Canvas 1' })).toBeVisible();
  await page.getByRole('button', { name: 'Back to 3D' }).click();
  await expect(page.getByRole('application', { name: 'Stage viewport' })).toBeVisible();
  expect(errors).toEqual([]);
});

test('the viewport starts and renders the live preview', async ({ page, engine }) => {
  await openStage(page, engine);
  const canvas = page.locator('canvas[data-viewport]').first();
  await expect(canvas).toBeVisible();
  await expect(page.getByText(/viewport unavailable/i)).toHaveCount(0);
});

test('exports the points CSV: header plus one row per pixel', async ({ page, engine }) => {
  await openStage(page, engine);
  const download = page.waitForEvent('download');
  await page.getByRole('group', { name: 'Export' }).getByRole('button', { name: 'Export points CSV…' }).click();
  const file = await download;
  expect(file.suggestedFilename()).toMatch(/-points\.csv$/);
  const text = await readFile(await file.path(), 'utf8');
  const lines = text.trim().split('\n');
  expect(lines[0]).toBe('name,node,x,y,z,strand,controller,port,universe,channel');
  // The demo stage has 50 pixels (the pixel-count chip).
  expect(lines).toHaveLength(51);
});

test('the inspector shows the prop buffer map with its size', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await openStage(page, engine);
  await props(page).getByRole('treeitem', { name: /Truss/ }).click();
  await expect(page.getByTestId('buffer-size')).toHaveText('50 × 1 · 50 px');
  expect(engine.m1a.engine.allReceived('stage.buffer_map').length).toBeGreaterThan(0);
  expect(errors).toEqual([]);
});

async function stageClient(browser: Browser, engine: MockEngineServer): Promise<Page> {
  const page = await (await browser.newContext()).newPage();
  await openStage(page, engine);
  return page;
}

test('presence: other clients show in the top bar and their selection outlines the prop', async ({
  page,
  engine,
  browser,
}) => {
  await openStage(page, engine);
  const other = await stageClient(browser, engine);
  await expect(page.getByTestId('clients-count')).toContainText('2');
  const others = page.getByRole('group', { name: 'Also connected: 1' });
  await expect(others.getByTestId('presence-avatar')).toHaveAttribute('title', /· stage$/);
  await props(other).getByRole('treeitem', { name: /Truss/ }).click();
  await expect.poll(() => engine.m1a.engine.allReceived('presence.set').length).toBeGreaterThan(0);
  const vp = page.getByRole('application', { name: 'Stage viewport' });
  await expect(vp.getByTestId('presence-outline')).toHaveCount(1, { timeout: 20_000 });
  await other.context().close();
  await expect(page.getByRole('group', { name: /Also connected/ })).toHaveCount(0);
});

test('the output-faithful preview outlines the props of a limiting PSU', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await openStage(page, engine);
  const vp = page.getByRole('application', { name: 'Stage viewport' });
  addPower(engine);
  await expect(
    page.getByRole('status', { name: 'Engine status' }).getByRole('button', { name: /^Power/ }),
  ).toBeVisible();
  await expect(vp.getByTestId('power-outline')).toHaveCount(0);
  limitPower(engine);
  // The Truss is on the roof PSU's zone (c1 port 1).
  await expect(vp.getByTestId('power-outline')).toHaveCount(1, { timeout: 20_000 });
  await expect(vp.getByTestId('power-outline')).toHaveAttribute('data-prop', 'p1');
  // Recovered: the issue clears and the limiter lets go.
  engine.m1a.engine.setStatus({ health_issues: [] });
  engine.m1a.engine.setPowerMeters(null);
  await expect(vp.getByTestId('power-outline')).toHaveCount(0);
  expect(errors).toEqual([]);
});
