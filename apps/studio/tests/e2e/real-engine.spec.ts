import { expect, type Page, test as base } from '@playwright/test';

import { engineAvailable, ENGINE_BIN, observePixels, type RealEngine, startRealEngine } from './fixtures/realEngine';

/**
 * The real app end to end (M1b exit): `lux-engine studio` serves the Studio on
 * its own origin; the page connects by itself (local session, no code, no
 * token copying), shows the bundled First Light project, and fader gestures
 * change the engine's pixel output, as one undo step each, with undo / redo /
 * save / reopen from the UI.
 *
 * Needs the engine binary (`cargo build -p lux-engine`, or `LUX_ENGINE_BIN`).
 * Without it the tests are skipped, unless `LUX_ENGINE_E2E=1` demands them.
 */
const required = process.env['LUX_ENGINE_E2E'] === '1';

const test = base.extend<{ engine: RealEngine }>({
  // eslint-disable-next-line no-empty-pattern -- Playwright fixtures take their dependencies as a destructured object.
  engine: async ({}, use) => {
    const engine = await startRealEngine();
    try {
      await use(engine);
    } finally {
      await engine.stop();
    }
  },
});

test.skip(!engineAvailable() && !required, `no engine binary at ${ENGINE_BIN} (cargo build -p lux-engine)`);

function trackErrors(page: Page): string[] {
  const errors: string[] = [];
  page.on('pageerror', (err) => errors.push(`pageerror: ${err.message}`));
  page.on('console', (msg) => {
    if (msg.type() === 'error') errors.push(`console: ${msg.text()}`);
  });
  return errors;
}

async function openStudio(page: Page, engine: RealEngine): Promise<void> {
  await page.goto(engine.url);
  await expect(page.getByRole('status', { name: 'Engine status' })).toContainText('Engine', { timeout: 15_000 });
  await expect(page.getByRole('button', { name: /^Project: First Light/ })).toBeVisible();
}

async function palette(page: Page, command: string): Promise<void> {
  await page.keyboard.press('Control+k');
  const input = page.getByRole('combobox');
  await input.fill(command);
  await input.press('Enter');
}

const undoHistory = (page: Page) => page.getByRole('list', { name: 'Undo history' }).getByRole('button');

test('one command: the engine serves the Studio, which connects by itself and shows the project', async ({
  page,
  engine,
}) => {
  const errors = trackErrors(page);
  await openStudio(page, engine);
  expect(await page.evaluate(() => globalThis.crossOriginIsolated)).toBe(true);
  await expect(page.getByText('This browser is not paired with the engine yet', { exact: false })).toHaveCount(0);

  await page.keyboard.press('Control+3');
  const mixer = page.getByRole('group', { name: 'Mixer' });
  await expect(mixer.getByRole('region')).toHaveCount(3);
  await expect(mixer.getByRole('region').first()).toHaveAttribute('aria-label', 'Track Rainbow chase');
  await expect(page.getByRole('slider', { name: 'Matrix sparkle opacity' })).toHaveAttribute('aria-valuetext', '90%');

  // A reload (the session token lived in memory only) connects again without asking.
  await page.reload();
  await expect(page.getByRole('status', { name: 'Engine status' })).toContainText('Engine', { timeout: 15_000 });
  await expect(page.getByRole('group', { name: 'Mixer' }).getByRole('region')).toHaveCount(3);
  expect(errors).toEqual([]);
});

test('a fader gesture changes the LEDs and is one undo step; undo, redo, save and reopen', async ({ page, engine }) => {
  const errors = trackErrors(page);
  const pixels = await observePixels(engine);
  try {
    await openStudio(page, engine);
    await page.keyboard.press('Control+3');
    await expect.poll(() => pixels.brightness() ?? 0, { message: 'the show renders lit pixels' }).toBeGreaterThan(0);

    // Drag the master fader all the way down: many live.set, the LEDs go dark while dragging.
    const master = page.getByRole('slider', { name: 'Master intensity' });
    const box = await master.boundingBox();
    if (box === null) throw new Error('master fader has no box');
    const x = box.x + box.width / 2;
    await page.mouse.move(x, box.y + 4);
    await page.mouse.down();
    for (let y = box.y + 4; y <= box.y + box.height + 40; y += 12) await page.mouse.move(x, y);
    await expect.poll(() => pixels.brightness(), { message: 'LEDs follow the master fader' }).toBe(0);
    await page.mouse.up();
    await expect(master).toHaveAttribute('aria-valuenow', '0');

    // The whole drag is ONE undo entry.
    await palette(page, 'Show History panel');
    await expect(undoHistory(page)).toHaveCount(1);
    await expect(undoHistory(page).first()).toContainText('Set intensity');

    // Undo brings the light back; redo takes it away again.
    await palette(page, 'Undo');
    await expect.poll(() => pixels.brightness() ?? 0).toBeGreaterThan(0);
    await expect(master).toHaveAttribute('aria-valuenow', '1');
    await palette(page, 'Redo');
    await expect.poll(() => pixels.brightness()).toBe(0);
    await expect(master).toHaveAttribute('aria-valuenow', '0');

    // Save (Ctrl+S): the unsaved-changes mark goes away.
    await expect(page.getByRole('button', { name: /^Project: First Light \(unsaved changes\)/ })).toBeVisible();
    await page.keyboard.press('Control+s');
    await expect(page.getByRole('button', { name: /^Project: First Light$/ })).toBeVisible();

    // Light it again (not saved), then reopen the saved project: the saved (dark) master returns,
    // with a fresh history.
    await master.focus();
    await master.press('End');
    await expect.poll(() => pixels.brightness() ?? 0).toBeGreaterThan(0);
    await expect(page.getByRole('button', { name: /unsaved changes/ })).toBeVisible();
    await palette(page, 'Open project');
    const dialog = page.getByRole('dialog', { name: 'Open project' });
    await dialog.getByLabel('Project path on the engine').fill(engine.project);
    await dialog.getByRole('button', { name: 'Open' }).click();
    await expect(dialog).toHaveCount(0);
    await expect(page.getByRole('slider', { name: 'Master intensity' })).toHaveAttribute('aria-valuenow', '0');
    await expect.poll(() => pixels.brightness()).toBe(0);
    await expect(page.getByRole('list', { name: 'Undo history' })).toHaveCount(0);
    expect(errors).toEqual([]);
  } finally {
    pixels.close();
  }
});
