import { expect, type Page, test } from '@playwright/test';

/** Fails the test on any uncaught page error or console error. */
function trackErrors(page: Page): string[] {
  const errors: string[] = [];
  page.on('pageerror', (err) => errors.push(`pageerror: ${err.message}`));
  page.on('console', (msg) => {
    if (msg.type() === 'error') errors.push(`console: ${msg.text()}`);
  });
  return errors;
}

test('workspace loads with mode tabs and switches modes', async ({ page }) => {
  const errors = trackErrors(page);
  await page.goto('/');
  await expect(page).toHaveTitle('Studio · LuxGraph Studio');

  // `/` opens the workspace in the last used mode (Stage on a fresh profile); modes are routes.
  await expect(page).toHaveURL(/\/stage$/);
  const modes = page.getByRole('tablist', { name: 'Workspace modes' });
  await expect(modes.getByRole('tab')).toHaveText(['Stage', 'Content', 'Perform', 'Arrange', 'Output', 'Show']);
  await expect(modes.getByRole('tab', { name: 'Stage' })).toHaveAttribute('aria-selected', 'true');

  await modes.getByRole('tab', { name: 'Perform' }).click();
  await expect(page).toHaveURL(/\/perform$/);
  await expect(modes.getByRole('tab', { name: 'Perform' })).toHaveAttribute('aria-selected', 'true');
  // Without an engine the main view is the connection screen.
  await expect(page.locator('#workspace-main')).toContainText('Connect to an engine');
  expect(errors).toEqual([]);
});

test('the app is cross-origin isolated (SharedArrayBuffer for the LiveBus, 07 §3.3)', async ({ page }) => {
  await page.goto('/');
  expect(await page.evaluate(() => globalThis.crossOriginIsolated)).toBe(true);
});

test('/design is reachable in-app and renders token swatches with their values', async ({ page }) => {
  const errors = trackErrors(page);
  await page.goto('/');
  await page.getByRole('link', { name: 'Design system' }).click();
  await expect(page).toHaveURL(/\/design$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Design system' })).toBeVisible();

  const base0 = page.locator('[data-token="color.base.0"] [data-token-value]');
  await expect(base0).toHaveText('#07080B');

  // The swatch chip paints exactly the token value.
  const chipColor = await page
    .locator('[data-token="color.base.0"] > span[aria-hidden="true"]')
    .evaluate((el) => getComputedStyle(el).backgroundColor);
  expect(chipColor).toBe('rgb(7, 8, 11)');

  await page.goBack();
  await expect(page.getByRole('tablist', { name: 'Workspace modes' })).toBeVisible();
  expect(errors).toEqual([]);
});

test('deep link to /design works (server falls back to index.html)', async ({ page }) => {
  await page.goto('/design');
  await expect(page.getByRole('heading', { level: 1, name: 'Design system' })).toBeVisible();
});

test('unknown paths render Not found', async ({ page }) => {
  await page.goto('/no-such-page');
  await expect(page.getByRole('heading', { name: 'Not found' })).toBeVisible();
  await expect(page).toHaveTitle('Not found · LuxGraph Studio');
});

test('global styles come from tokens: dark base canvas', async ({ page }) => {
  await page.goto('/');
  const bg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
  expect(bg).toBe('rgb(7, 8, 11)');
});
