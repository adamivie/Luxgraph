/**
 * Playwright fixtures and page helpers for the `real` project: an
 * {@link EngineProcess} per test (options via `test.use({ engineOptions })`),
 * a scripted {@link EngineProbe}, and helpers that drive the Studio the way a
 * user does (keyboard shortcuts, the command palette, pointer drags).
 *
 * On failure the engine's log is attached to the report.
 */

import { expect, type Locator, type Page, test as base } from '@playwright/test';

import { type EngineOptions, EngineProcess } from './engine';
import { EngineProbe } from './probe';

export { expect };

export const test = base.extend<{
  engineOptions: EngineOptions;
  engine: EngineProcess;
  probe: EngineProbe;
}>({
  engineOptions: [{}, { option: true }],
  engine: async ({ engineOptions }, use, testInfo) => {
    const engine = await EngineProcess.start(engineOptions);
    try {
      await use(engine);
    } finally {
      if (testInfo.status !== testInfo.expectedStatus) {
        await testInfo.attach('engine.log', { body: engine.log, contentType: 'text/plain' });
      }
      await engine.dispose();
    }
  },
  probe: async ({ engine }, use) => {
    const probe = await EngineProbe.connect(engine);
    try {
      await use(probe);
      expect(probe.errors, 'the engine pixel stream decodes without errors').toEqual([]);
    } finally {
      probe.close();
    }
  },
});

/** Records uncaught page errors and console errors (tests assert none). */
export function trackErrors(page: Page): string[] {
  const errors: string[] = [];
  page.on('pageerror', (err) => errors.push(`pageerror: ${err.message}`));
  page.on('console', (msg) => {
    if (msg.type() === 'error') errors.push(`console: ${msg.text()}`);
  });
  return errors;
}

/** The engine status cluster in the top bar shows a live engine. */
export async function expectLive(page: Page, timeout = 20_000): Promise<void> {
  await expect(page.getByRole('status', { name: 'Engine status' })).toContainText('Engine', { timeout });
  await expect(reconnectBanner(page)).toHaveCount(0, { timeout });
}

/**
 * Opens the Studio at `origin.url` (the engine itself, or a dev server in front of it) and waits
 * for the project (`project`, First Light by default) to load (no pairing, no token).
 */
export async function openStudio(
  page: Page,
  origin: { readonly url: string },
  path = '',
  project = 'First Light',
): Promise<void> {
  await page.goto(`${origin.url}${path}`);
  await expectLive(page);
  await expect(page.getByRole('button', { name: `Project: ${project}` })).toBeVisible();
}

/** Runs a command through the command palette (Ctrl+K). */
export async function palette(page: Page, command: string): Promise<void> {
  await page.keyboard.press('Control+k');
  const input = page.getByRole('combobox', { name: 'Search commands, tracks and parameters' });
  await input.fill(command);
  await input.press('Enter');
  await expect(input).toHaveCount(0);
}

export const projectButton = (page: Page): Locator => page.getByRole('button', { name: /^Project: / });
export const masterFader = (page: Page): Locator => page.getByRole('slider', { name: 'Master intensity' });
export const undoHistory = (page: Page): Locator =>
  page.getByRole('list', { name: 'Undo history' }).getByRole('button');
export const reconnectBanner = (page: Page): Locator => page.getByText(/Reconnecting to the engine/);

/** Drags a vertical fader from its top to below its bottom (value 1 → 0) in small steps. */
export async function dragFaderToBottom(page: Page, fader: Locator, hold?: () => Promise<void>): Promise<void> {
  const box = await fader.boundingBox();
  if (box === null) throw new Error('the fader has no layout box');
  const x = box.x + box.width / 2;
  await page.mouse.move(x, box.y + 4);
  await page.mouse.down();
  for (let y = box.y + 4; y <= box.y + box.height + 40; y += 12) await page.mouse.move(x, y);
  if (hold !== undefined) await hold();
  await page.mouse.up();
}
