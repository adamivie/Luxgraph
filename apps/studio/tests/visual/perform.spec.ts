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

/**
 * Pins full effects (pref `view.fx`): the automatic low-FX switch (07 §7.5) can fire under a
 * loaded software rasteriser and its toast would land in the shot.
 */
async function pinFullEffects(page: Page): Promise<void> {
  await page.goto('/');
  await page.evaluate(
    () =>
      new Promise<void>((resolve, reject) => {
        const open = indexedDB.open('luxgraph-prefs', 1);
        open.onupgradeneeded = () => {
          if (!open.result.objectStoreNames.contains('prefs')) open.result.createObjectStore('prefs');
        };
        open.onerror = () => {
          reject(open.error ?? new Error('prefs database'));
        };
        open.onsuccess = () => {
          const tx = open.result.transaction('prefs', 'readwrite');
          tx.objectStore('prefs').put('normal', 'view.fx');
          tx.oncomplete = () => {
            open.result.close();
            resolve();
          };
          tx.onerror = () => {
            reject(tx.error ?? new Error('prefs write'));
          };
        };
      }),
  );
  await page.reload();
}

async function open(page: Page, engine: MockEngineServer, path: string): Promise<void> {
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await pinFullEffects(page);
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

test('mixer overflow: edge fade, "N more" chips and the scroll thumb (C1)', async ({ page }) => {
  const engine = await startMockEngineServer({ extraTracks: 9, inserts: true });
  try {
    await open(page, engine, '/perform');
    const scroller = page.getByTestId('mixer-scroll');
    await expect(scroller).toHaveAttribute('data-fade', 'end');
    const more = page.getByRole('button', { name: /^Scroll to \d+ more strips? after$/ });
    await expect(more).toBeVisible();
    await page.mouse.move(1, 1);
    await expect(page.getByTestId('perform-mode')).toHaveScreenshot('perform-mixer-overflow-start.png');

    // The chip reveals the next hidden strip; both edges then fade.
    const before = await scroller.evaluate((el) => el.scrollLeft);
    await more.click();
    await expect.poll(() => scroller.evaluate((el) => el.scrollLeft)).toBeGreaterThan(before);
    await expect(scroller).toHaveAttribute('data-fade', 'both');
    await expect(page.getByRole('button', { name: /^Scroll to \d+ more strips? before$/ })).toBeVisible();
    await page.mouse.move(1, 1);
    await expect(page.getByTestId('perform-mode')).toHaveScreenshot('perform-mixer-overflow-middle.png');
  } finally {
    await engine.close();
  }
});

test('mixer strips keep equal fader heights with and without inserts (C1)', async ({ page }) => {
  const engine = await startMockEngineServer({ inserts: true });
  try {
    await open(page, engine, '/perform');
    const fader = (track: string) => page.getByRole('slider', { name: `${track} opacity` });
    const boxes = await Promise.all(['Wash', 'Beams', 'Strobe'].map((t) => fader(t).boundingBox()));
    const heights = boxes.map((b) => Math.round(b?.height ?? 0));
    const tops = boxes.map((b) => Math.round(b?.y ?? 0));
    expect(new Set(heights).size).toBe(1);
    expect(new Set(tops).size).toBe(1);
    expect(heights[0]).toBeGreaterThan(80);
    await page.mouse.move(1, 1);
    await expect(page.getByRole('group', { name: 'Mixer' })).toHaveScreenshot('perform-mixer-equal-faders.png');
  } finally {
    await engine.close();
  }
});

test('clip thumbnails of a scoped track are framed on what it lights (C1)', async ({ page }) => {
  const engine = await startMockEngineServer({ clipSlots: true, scopedTrack: true });
  try {
    await open(page, engine, '/perform');
    await page.getByRole('radio', { name: 'Clips' }).click();
    const grid = page.getByRole('table', { name: 'Clip grid' });
    await grid.getByRole('button', { name: /Drop/ }).click();
    await expect(page.getByTestId('clip-thumb-t1')).toBeAttached();
    // The mock's tap frames arrive at 0, 120 and 400 ms; the framing eases over ~0.2 s.
    await page.waitForTimeout(1200);
    await page.mouse.move(1, 1);
    await expect(grid).toHaveScreenshot('perform-clip-thumb-scoped.png');
  } finally {
    await engine.close();
  }
});
