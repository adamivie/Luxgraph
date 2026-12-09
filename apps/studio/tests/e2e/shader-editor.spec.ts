import AxeBuilder from '@axe-core/playwright';
import { expect, type Locator, type Page, test as base } from '@playwright/test';

import { type MockEngineServer, startMockEngineServer } from './fixtures/mockEngineServer';

/**
 * The WGSL shader editor against the mock engine (docs/dev/M1c-B3.md §3,
 * §5–§7): a palette template creates a shader node in one undo step and
 * focuses its editor; an error reflects as you type, blocks the apply and
 * lists the problem; fixing it auto-applies once; the build banner follows
 * `shader.status` (GPU rejection, CPU backend → Retry GPU); the large editor
 * keeps the text; axe on the inspector with the editor open.
 *
 * Owner: editor agent.
 */

type Rec = Record<string, unknown>;

const rec = (v: unknown): Rec => (typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Rec) : {});

const GRAPH: Rec = {
  id: 'gsh',
  name: 'Shaders',
  kind: 'Content',
  nodes: {
    n1: { id: 'n1', ty: 'lux.gen.plasma@1', label: null, params: {}, bypass: false, on_error: null, pos: [0, 0] },
  },
  edges: {},
};

const test = base.extend<{ engine: MockEngineServer }>({
  // eslint-disable-next-line no-empty-pattern -- Playwright fixtures take their dependencies as a destructured object.
  engine: async ({}, use) => {
    const server = await startMockEngineServer({ graphs: { gsh: GRAPH } });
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

/** The ids of the graph's shader nodes. */
function shaderNodes(engine: MockEngineServer): string[] {
  const nodes = rec(engine.m1a.engine.getAt('/graphs/gsh/nodes'));
  return Object.keys(nodes).filter((id) => String(rec(nodes[id])['ty']).startsWith('user.shader:'));
}

const sourceOf = (engine: MockEngineServer, node: string): string =>
  String(engine.m1a.engine.getAt(`/graphs/gsh/nodes/${node}/params/source`));

/** Adds the Field template from the palette (Enter on the first hit, or a click on it) and returns the new node's id; its editor has focus. */
async function addFieldShader(
  page: Page,
  engine: MockEngineServer,
  canvas: Locator,
  pick: 'click' | 'enter' = 'enter',
): Promise<string> {
  await canvas.focus();
  await page.keyboard.press('Tab');
  const palette = page.getByRole('dialog', { name: 'Add node' });
  await expect(palette).toBeVisible();
  await palette.getByRole('combobox', { name: 'Search nodes' }).fill('field shader');
  const option = palette.getByRole('option', { name: /Field shader/ }).first();
  await expect(option).toBeVisible();
  if (pick === 'click') await option.click();
  else await page.keyboard.press('Enter');
  await expect.poll(() => shaderNodes(engine).length, { timeout: 5000 }).toBe(1);
  const id = shaderNodes(engine)[0] ?? '';
  await expect(page.getByRole('textbox', { name: /^WGSL source of / })).toBeFocused({ timeout: 5000 });
  return id;
}

test('a template creates a shader node in one step; errors block the apply, the fix auto-applies once', async ({
  page,
  engine,
}) => {
  const errors = trackErrors(page);
  await connect(page, engine);
  const canvas = await openGraph(page, 'Shaders');
  const undoBefore = engine.m1a.undoLabels().length;
  const node = await addFieldShader(page, engine, canvas);
  expect(engine.m1a.undoLabels().slice(undoBefore)).toEqual(['Add Field shader']);
  const original = sourceOf(engine, node);

  const panel = page.getByTestId('shader-editor');
  await expect(panel.getByTestId('shader-apply-state')).toHaveText('Running');

  // An undeclared name: reflected as you type, squiggled, counted, never sent.
  await page.keyboard.press('Control+End');
  await page.keyboard.insertText('\nconst broken = undefined_value;');
  await expect(panel.getByTestId('shader-problem-count')).toHaveText('1 error');
  await expect(panel.locator('.cm-lintRange-error')).toHaveCount(1);
  const apply = panel.getByRole('button', { name: 'Apply' });
  await expect(apply).toHaveAttribute('aria-disabled', 'true');
  await page.waitForTimeout(900);
  expect(sourceOf(engine, node)).toBe(original);

  // The problems list reveals the span in the editor.
  await panel.getByRole('button', { name: /Problems/ }).click();
  await panel.getByRole('option', { name: /E0701/ }).click();
  expect(await page.evaluate(() => window.getSelection()?.toString() ?? '')).toBe('undefined_value');

  // Fix the line: auto-apply sends one `set_shader_source`.
  await page.getByRole('textbox', { name: /^WGSL source of / }).focus();
  await page.keyboard.press('Control+End');
  await page.keyboard.press('Shift+Home');
  await page.keyboard.insertText('const ok_value = 1.0;');
  await expect.poll(() => sourceOf(engine, node), { timeout: 5000 }).toContain('const ok_value = 1.0;');
  expect(sourceOf(engine, node)).not.toContain('undefined_value');
  await expect(panel.getByTestId('shader-problem-count')).toHaveText('No problems');
  expect(engine.m1a.undoLabels().slice(undoBefore)).toEqual(['Add Field shader', 'Edit shader']);
  expect(errors).toEqual([]);
});

test('the build banner follows shader.status: GPU rejection, then CPU backend with Retry GPU', async ({
  page,
  engine,
}) => {
  const errors = trackErrors(page);
  await connect(page, engine);
  const canvas = await openGraph(page, 'Shaders');
  const node = await addFieldShader(page, engine, canvas, 'click');
  const panel = page.getByTestId('shader-editor');

  engine.m1a.engine.setShaderState(node, 'rejected_last_good');
  await expect(panel.getByText('Last good version running — the GPU rejected this version')).toBeVisible({
    timeout: 5000,
  });

  engine.m1a.engine.setShaderState(node, 'cpu_backend');
  await expect(panel.getByText(/The engine renders on the CPU/)).toBeVisible({ timeout: 5000 });
  await panel.getByRole('button', { name: 'Retry GPU' }).click();
  await expect(panel.getByText(/The engine renders on the CPU/)).toHaveCount(0, { timeout: 5000 });
  expect(engine.m1a.engine.allReceived('engine.gpu_retry')).toHaveLength(1);
  expect(errors).toEqual([]);
});

test('the large editor keeps the draft; two Escapes release the keyboard; axe passes with the editor open', async ({
  page,
  engine,
}) => {
  await connect(page, engine);
  const canvas = await openGraph(page, 'Shaders');
  await addFieldShader(page, engine, canvas);
  const panel = page.getByTestId('shader-editor');
  await panel.getByRole('button', { name: 'Live' }).click();
  await page.getByRole('textbox', { name: /^WGSL source of / }).focus();
  await page.keyboard.press('Control+End');
  await page.keyboard.insertText('\n// a draft line');
  await expect(panel.getByTestId('shader-apply-state')).toHaveText('● Unapplied changes', { timeout: 5000 });

  await panel.getByRole('button', { name: 'Open the large editor' }).click();
  const overlay = page.getByRole('dialog', { name: /^Shader code of / });
  await expect(overlay).toBeVisible();
  await expect(overlay.getByText('// a draft line')).toBeVisible();
  await overlay.getByRole('button', { name: 'Close' }).click();
  await expect(overlay).toHaveCount(0);
  await expect(panel.getByText('// a draft line')).toBeVisible();

  const editor = page.getByRole('textbox', { name: /^WGSL source of / });
  await editor.focus();
  await page.keyboard.press('Escape');
  await page.keyboard.press('Escape');
  await expect(editor).not.toBeFocused();

  // M1c-C1: with nothing to list, the problems area is one summary line (no toggle).
  await expect(panel.getByTestId('shader-problem-count')).toHaveText('No problems');
  await expect(panel.getByRole('button', { name: /Problems/ })).toHaveCount(0);
  const results = await new AxeBuilder({ page }).include('main').analyze();
  expect(results.violations.map((v) => `${v.id}: ${v.help}`)).toEqual([]);
});

test('the editor keeps the page fixed and its gutter opaque over horizontally scrolled code', async ({
  page,
  engine,
}) => {
  await connect(page, engine);
  const canvas = await openGraph(page, 'Shaders');
  await addFieldShader(page, engine, canvas);
  const panel = page.getByTestId('shader-editor');
  // CodeMirror's tooltip container (appended to <body> with the theme's scope class) must not
  // take room: the Studio is a fixed full-window app, the document never scrolls.
  const page0 = await page.evaluate(() => [document.documentElement.scrollHeight, window.innerHeight]);
  expect(page0[0]).toBe(page0[1]);
  // A long line scrolls under the sticky gutter: the gutter is painted, the code does not show through.
  await page.keyboard.press('Control+End');
  await page.keyboard.insertText(`\n// ${'wide '.repeat(60)}`);
  await page.keyboard.press('End');
  const scroller = panel.locator('.cm-scroller');
  await expect.poll(() => scroller.evaluate((el) => el.scrollLeft)).toBeGreaterThan(0);
  const gutterBg = await panel.locator('.cm-gutters').evaluate((el) => getComputedStyle(el).backgroundColor);
  expect(gutterBg).toMatch(/^rgb\(/);
  expect(await page.evaluate(() => document.scrollingElement?.scrollTop ?? -1)).toBe(0);
});

test('a shader node opens the inspector 420 px wide; Dock moves the editor below the canvas and back (M1c-C1)', async ({
  page,
  engine,
}) => {
  await connect(page, engine);
  const canvas = await openGraph(page, 'Shaders');
  await addFieldShader(page, engine, canvas);
  const panel = page.getByTestId('shader-editor');
  const right = page.getByRole('region', { name: 'Right panels' });
  await expect(right.getByTestId('shader-editor')).toBeVisible();
  await expect.poll(async () => (await right.boundingBox())?.width ?? 0).toBe(420);

  const dock = panel.getByTestId('shader-dock');
  await dock.click();
  await expect(dock).toHaveAttribute('aria-pressed', 'true');
  const bottom = page.getByRole('region', { name: 'Bottom panels' });
  await expect(bottom.getByTestId('shader-editor')).toBeVisible();
  const canvasBox = await canvas.boundingBox();
  const bottomBox = await bottom.boundingBox();
  expect((bottomBox?.y ?? 0) >= (canvasBox?.y ?? 0) + (canvasBox?.height ?? 0) - 1).toBe(true);

  await bottom.getByTestId('shader-dock').click();
  await expect(right.getByTestId('shader-editor')).toBeVisible();
});

test('inside an inline subgraph the palette offers the templates; the shader node is created there, editable, with its build state (C1 §6.6)', async ({
  page,
  engine,
}) => {
  const errors = trackErrors(page);
  await connect(page, engine);
  const canvas = await openGraph(page, 'Shaders');
  await page.locator('[aria-roledescription="node"][aria-label*="Plasma"]').click();
  await page.keyboard.press('Control+g');
  const hostOf = (): Rec | undefined =>
    Object.values(rec(engine.m1a.engine.getAt('/graphs/gsh/nodes')))
      .map(rec)
      .find((n) => n['ty'] === 'lux.struct.subgraph@1');
  await expect.poll(() => hostOf() !== undefined).toBe(true);
  const host = String(hostOf()?.['id']);
  await page.locator('[aria-roledescription="node"][aria-label*="Group"]').click();
  await canvas.focus();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('navigation', { name: 'Graph path' })).toContainText('Group');

  await page.getByRole('application', { name: /^Graph / }).focus();
  await page.keyboard.press('Tab');
  const palette = page.getByRole('dialog', { name: 'Add node' });
  await palette.getByRole('combobox', { name: 'Search nodes' }).fill('field shader');
  await expect(palette.getByRole('option', { name: /Field shader/ }).first()).toBeVisible();
  await page.keyboard.press('Enter');

  // Created inside the host's inline graph (one undo step), not at the top level.
  const innerShaders = (): string[] => {
    const nodes = rec(rec(rec(hostOf()?.['subgraph'])['Inline'])['nodes']);
    return Object.keys(nodes).filter((id) => String(rec(nodes[id])['ty']).startsWith('user.shader:'));
  };
  await expect.poll(innerShaders, { timeout: 5000 }).toHaveLength(1);
  expect(shaderNodes(engine)).toEqual([]);
  expect(engine.m1a.undoLabels().at(-1)).toBe('Add Field shader');
  const node = innerShaders()[0] ?? '';
  const adds = engine.m1a.engine
    .allReceived('cmd.apply')
    .flatMap((m) => (rec(rec(m)['params'])['commands'] as unknown[] | undefined) ?? [])
    .map((c) => rec(rec(c)['args']))
    .filter((a) => a['op'] === 'add_shader_node');
  expect(adds.at(-1)?.['at']).toEqual([host]);

  // Its editor is editable (not the read-only inline reason) and follows its build state.
  const source = page.getByRole('textbox', { name: /^WGSL source of / });
  await expect(source).toBeFocused({ timeout: 5000 });
  await expect(source).not.toHaveAttribute('aria-readonly', 'true');
  const panel = page.getByTestId('shader-editor');
  await expect(panel.getByTestId('shader-apply-state')).toHaveText('Running');
  engine.m1a.engine.setShaderState(node, 'rejected_last_good');
  await expect(panel.getByText('Last good version running — the GPU rejected this version')).toBeVisible({
    timeout: 5000,
  });
  expect(errors).toEqual([]);
});
