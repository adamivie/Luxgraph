import { expect, type Locator, type Page, test as base } from '@playwright/test';

import { type MockEngineServer, startMockEngineServer } from '../e2e/fixtures/mockEngineServer';

/**
 * Shader editor layout goldens (M1c-C1, B3 §6): the inspector at the 420 px
 * shader width with the reflected params above a one-line "No problems", and
 * the editor docked full width below the canvas.
 *
 * Owner: nodeeditor agent.
 */

type Rec = Record<string, unknown>;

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

async function openWithShader(page: Page, engine: MockEngineServer): Promise<Locator> {
  await page.goto('/');
  await page.getByRole('textbox', { name: 'Engine address' }).fill(engine.url);
  await page.getByRole('button', { name: 'Connect' }).click();
  await page.getByLabel('Or an access token').fill('test-token');
  await page.getByRole('button', { name: 'Use token' }).click();
  await expect(page.getByRole('heading', { name: 'Stage' })).toBeVisible();
  await page.keyboard.press('Control+2');
  await page.getByRole('button', { name: 'Graphs…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Open graph' });
  await dialog.getByRole('combobox', { name: 'Search graphs' }).fill('Shaders');
  await dialog
    .getByRole('option', { name: /Shaders/ })
    .first()
    .click();
  const canvas = page.getByRole('application', { name: 'Graph Shaders' });
  await expect(canvas).toBeVisible();
  await canvas.focus();
  await page.keyboard.press('Tab');
  const palette = page.getByRole('dialog', { name: 'Add node' });
  await palette.getByRole('combobox', { name: 'Search nodes' }).fill('field shader');
  await expect(palette.getByRole('option', { name: /Field shader/ }).first()).toBeVisible();
  await page.keyboard.press('Enter');
  const panel = page.getByTestId('shader-editor');
  await expect(panel.getByTestId('shader-problem-count')).toHaveText('No problems', { timeout: 5000 });
  await page.mouse.move(0, 0);
  await page.evaluate(async () => {
    await document.fonts.ready;
  });
  await page.waitForTimeout(300);
  return panel;
}

/** Node thumbnails and the editor caret animate; masked. */
const masks = (page: Page): Locator[] => [
  page.locator('[aria-roledescription="node"] canvas'),
  page.locator('.cm-cursorLayer'),
];

test('shader inspector at 420 px: params above a one-line problems summary', async ({ page, engine }) => {
  await openWithShader(page, engine);
  const right = page.getByRole('region', { name: 'Right panels' });
  await expect.poll(async () => (await right.boundingBox())?.width ?? 0).toBe(420);
  await expect(right).toHaveScreenshot('shader-inspector-420.png', { mask: masks(page) });
});

test('shader editor docked below the canvas', async ({ page, engine }) => {
  const panel = await openWithShader(page, engine);
  await panel.getByTestId('shader-dock').click();
  const bottom = page.getByRole('region', { name: 'Bottom panels' });
  await expect(bottom.getByTestId('shader-editor')).toBeVisible();
  await page.mouse.move(0, 0);
  await page.waitForTimeout(300);
  await expect(page).toHaveScreenshot('shader-editor-docked.png', { mask: masks(page) });
});
