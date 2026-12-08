import AxeBuilder from '@axe-core/playwright';
import { expect, type Page, test as base } from '@playwright/test';

import { type MockEngineServer, startMockEngineServer } from '../e2e/fixtures/mockEngineServer';

/**
 * Stage editor goldens (docs/dev/M1c-frontend.md §23.2, 07 §7.9/§7.11) on the
 * demo project served by the mock engine. The live 3D canvas is masked in the
 * workspace shots (its content is covered by the dedicated renderer golden
 * below, which draws a static frame); everything around it is pixel-checked.
 *
 * Owner: stage agent.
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
 * Pins full effects (pref `view.fx`), so the automatic low-FX switch (07 §7.5),
 * which SwiftShader's slow 3D frames can trigger at any moment, never changes
 * the picture or raises its toast mid-shot.
 */
async function pinFullEffects(page: Page): Promise<void> {
  await page.goto('/stage');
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

async function openStage(page: Page, engine: MockEngineServer): Promise<void> {
  await pinFullEffects(page);
  await page.getByRole('textbox', { name: 'Engine address' }).fill(engine.url);
  await page.getByRole('button', { name: 'Connect' }).click();
  await page.getByLabel('Or an access token').fill('test-token');
  await page.getByRole('button', { name: 'Use token' }).click();
  await expect(page.getByRole('tree', { name: 'Props by assembly' })).toBeVisible();
  await page.evaluate(async () => {
    await document.fonts.ready;
  });
  await page.waitForTimeout(300);
}

async function shot(page: Page, name: string): Promise<void> {
  // Move the pointer off the viewport so no hover readout is captured.
  await page.mouse.move(1, 1);
  await expect(page).toHaveScreenshot(name, {
    mask: [
      page.locator('canvas[data-viewport]'),
      // Run-dependent values: the engine round-trip time and the mock engine's port.
      page.getByRole('status', { name: 'Engine status' }),
      page.getByTitle('Engine endpoint'),
    ],
  });
}

test('stage workspace: props list, toolbar and viewport chrome', async ({ page, engine }) => {
  await openStage(page, engine);
  await shot(page, 'stage-default.png');
});

test('stage prop inspector with the wiring overlay', async ({ page, engine }) => {
  await openStage(page, engine);
  await page.getByRole('tree', { name: 'Props by assembly' }).getByRole('treeitem', { name: /Truss/ }).click();
  await expect(page.getByLabel('Prop name')).toHaveValue('Truss');
  await shot(page, 'stage-prop-inspector.png');
});

test('stage wiring overlay', async ({ page, engine }) => {
  await openStage(page, engine);
  await page.getByRole('tree', { name: 'Props by assembly' }).getByRole('treeitem', { name: /Truss/ }).click();
  const wiring = page.getByRole('region', { name: 'Wiring' });
  await wiring.scrollIntoViewIfNeeded();
  await expect(wiring.getByRole('img', { name: /Wiring of Truss: 50 nodes/ })).toBeVisible();
  await page.mouse.move(1, 1);
  await expect(wiring).toHaveScreenshot('stage-wiring.png');
});

test('stage selection builder error', async ({ page, engine }) => {
  await openStage(page, engine);
  await page.getByRole('button', { name: 'Select by query…' }).click();
  await page.getByRole('combobox', { name: 'Selection query' }).fill('tag:roof &');
  await expect(page.getByRole('alert')).toContainText('Column 11');
  await shot(page, 'stage-query-error.png');
});

test('stage canvas 2D view', async ({ page, engine }) => {
  await openStage(page, engine);
  await page.getByRole('button', { name: 'Add', exact: true }).click();
  await page
    .getByRole('list', { name: 'Canvases' })
    .getByRole('button', { name: /Canvas 1/ })
    .dblclick();
  await expect(page.getByRole('group', { name: 'Canvas Canvas 1' })).toBeVisible();
  await page.waitForTimeout(300);
  await shot(page, 'stage-canvas-view.png');
});

test('stage import review', async ({ page, engine }) => {
  await openStage(page, engine);
  await page.getByRole('button', { name: 'Import…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Import to stage' });
  await dialog.getByLabel('File').setInputFiles({
    name: 'arc.csv',
    mimeType: 'text/csv',
    buffer: Buffer.from('x,y,z\n0,0,0\n0.5,0.4,0\n1,0.6,0\n1.5,0.4,0\n2,0,0\n'),
  });
  await dialog.getByRole('button', { name: 'Check import' }).click();
  await expect(dialog.getByLabel('Import review')).toBeVisible();
  await page.mouse.move(1, 1);
  await expect(dialog).toHaveScreenshot('stage-import-review.png');
});

test('stage workspace has no axe violations', async ({ page, engine }) => {
  await openStage(page, engine);
  await page.getByRole('tree', { name: 'Props by assembly' }).getByRole('treeitem', { name: /Truss/ }).click();
  const results = await new AxeBuilder({ page }).include('main').analyze();
  // The shell's `<main role="tabpanel">` (the mode container, shell-owned) is reported
  // separately; this test covers the stage editor inside it.
  const found = results.violations.flatMap((v) =>
    v.nodes.map((n) => `${v.id}: ${n.target.join(' ')}`).filter((s) => !s.endsWith(': #workspace-main')),
  );
  expect(found).toEqual([]);
});

test('renderer: static gradient frame (exit test 9 reference)', async ({ page }) => {
  await page.goto('/__perf/stage?pixels=20000&pattern=gradient');
  await expect(page.getByTestId('perf-readout')).toHaveAttribute('data-backend', /webgl2|webgpu/, { timeout: 30_000 });
  // First draw + bloom settle; the frame is static from here on.
  await page.waitForTimeout(1_500);
  await expect(page).toHaveScreenshot('stage-renderer-gradient.png', {
    mask: [page.getByTestId('perf-readout')],
    maxDiffPixelRatio: 0.005,
  });
});
