import AxeBuilder from '@axe-core/playwright';
import { expect, type Page, test as base } from '@playwright/test';

import { type MockEngineServer, startMockEngineServer } from '../e2e/fixtures/mockEngineServer';

/**
 * Perform and Show goldens (07 §7.11 VD-9 per mode, VD-6 low-FX): the mixer
 * with meters from the mock engine's deterministic `meters` snapshot, the
 * clip grid, and the Show operator surface with and without the show lock.
 *
 * Owner: design agent.
 */

const test = base.extend<{ engine: MockEngineServer }>({
  // eslint-disable-next-line no-empty-pattern -- Playwright fixtures take their dependencies as a destructured object.
  engine: async ({}, use) => {
    const server = await startMockEngineServer();
    await use(server);
    await server.close();
  },
});

async function open(page: Page, engine: MockEngineServer, path: string): Promise<void> {
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.goto('/');
  await page.getByRole('textbox', { name: 'Engine address' }).fill(engine.url);
  await page.getByRole('button', { name: 'Connect' }).click();
  await page.getByLabel('Or an access token').fill('test-token');
  await page.getByRole('button', { name: 'Use token' }).click();
  await expect(page.getByRole('heading', { name: 'Stage' })).toBeVisible();
  await page.goto(path);
  await page.evaluate(async () => {
    await document.fonts.ready;
  });
  // Meters and glow drivers draw their first frames.
  await page.waitForTimeout(400);
  expect(errors).toEqual([]);
}

test('VD-9 perform: mixer strips, meters, master', async ({ page, engine }) => {
  await open(page, engine, '/perform');
  const mode = page.getByTestId('perform-mode');
  await expect(mode.getByRole('img', { name: 'Wash level meter' })).toBeVisible();
  await expect(mode).toHaveScreenshot('vd9-perform-mixer.png');
});

test('VD-9 perform: clip grid', async ({ page, engine }) => {
  await open(page, engine, '/perform');
  await page.getByRole('radio', { name: 'Clips' }).click();
  await expect(page.getByTestId('perform-mode')).toHaveScreenshot('vd9-perform-clips.png');
});

test('VD-9 show: operator surface and the lock banner', async ({ page, engine }) => {
  await open(page, engine, '/show');
  const mode = page.getByTestId('show-mode');
  await expect(mode).toHaveScreenshot('vd9-show.png');
  engine.m1a.engine.setStatus({ show_lock: { by: 7, name: 'FOH desk', since_ms: 0 } });
  await expect(mode.getByText(/Show locked by FOH desk/)).toBeVisible();
  await expect(mode).toHaveScreenshot('vd9-show-locked.png');
});

test('VD-6 low-FX perform keeps the layout', async ({ page, engine }) => {
  await open(page, engine, '/perform');
  const strip = page.getByRole('region', { name: 'Track Wash' });
  const before = await strip.boundingBox();
  await page.evaluate(() => {
    document.documentElement.setAttribute('data-fx', 'low');
  });
  expect(await strip.boundingBox()).toEqual(before);
  await expect(page.getByTestId('perform-mode')).toHaveScreenshot('vd6-lowfx-perform.png');
});

test('perform and show have no axe violations', async ({ page, engine }) => {
  await open(page, engine, '/perform');
  const perform = await new AxeBuilder({ page }).include('[data-testid="perform-mode"]').analyze();
  expect(perform.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(' ')).join(', ')}`)).toEqual([]);
  await page.goto('/show');
  await expect(page.getByTestId('show-mode')).toBeVisible();
  const show = await new AxeBuilder({ page }).include('[data-testid="show-mode"]').analyze();
  expect(show.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(' ')).join(', ')}`)).toEqual([]);
});
