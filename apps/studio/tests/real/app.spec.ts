import { readFileSync } from 'node:fs';
import { join } from 'node:path';

import { FIRST_LIGHT_PIXELS } from './fixtures/engine';
import { sumRange } from './fixtures/probe';
import {
  dragFaderToBottom,
  expect,
  masterFader,
  openStudio,
  palette,
  projectButton,
  test,
  trackErrors,
  undoHistory,
} from './fixtures/test';

/**
 * The real app (07 §2.3 "one command"): `lux-engine studio` serves the Studio
 * build on its own origin; the page connects by itself (a local session, no
 * code, no token copying), shows the real project, and its edits reach the
 * engine: document values (`doc.get`), rendered pixels (a decoded `pixels`
 * stream), undo / redo, save and the project files on disk.
 */

const ROOFLINE = [0, 300] as const;
const MATRIX = [300, FIRST_LIGHT_PIXELS] as const;
const MASTER_DOC = '/mixer/master/intensity';

test.describe('default project', () => {
  test.use({ engineOptions: { project: 'default' } });

  test('one command: same-origin Studio connects by itself and shows the seeded First Light project', async ({
    page,
    engine,
  }) => {
    const errors = trackErrors(page);
    await openStudio(page, engine);
    expect(await page.evaluate(() => globalThis.crossOriginIsolated)).toBe(true);
    await expect(page.getByText('This browser is not paired with the engine yet', { exact: false })).toHaveCount(0);
    // The session token lives in memory only: nothing about it is kept in the page's storage.
    expect(await page.evaluate(() => JSON.stringify(localStorage).includes('token'))).toBe(false);

    await page.keyboard.press('Control+3');
    const mixer = page.getByRole('group', { name: 'Mixer' });
    await expect(mixer.getByRole('region', { name: /^Track / })).toHaveCount(2);
    await expect(mixer.getByRole('region', { name: 'Track Rainbow chase' })).toBeVisible();
    await expect(mixer.getByRole('region', { name: 'Track Matrix sparkle' })).toBeVisible();
    await expect(page.getByRole('slider', { name: 'Matrix sparkle opacity' })).toHaveAttribute('aria-valuetext', '90%');

    // A reload connects again without asking (a fresh local session).
    await page.reload();
    await expect(page.getByRole('group', { name: 'Mixer' }).getByRole('region', { name: /^Track / })).toHaveCount(2, {
      timeout: 20_000,
    });
    expect(errors).toEqual([]);
  });
});

test('Output mode lists the real controllers with their protocols, endpoints and live health', async ({
  page,
  engine,
}) => {
  const errors = trackErrors(page);
  await openStudio(page, engine, 'output');
  const table = page.getByRole('table', { name: 'Controllers' });
  const rows = table.getByRole('row');
  // Header + three controllers (RUNNING.md §2).
  await expect(rows).toHaveCount(4);
  const expectRow = async (name: string, protocol: string): Promise<void> => {
    const row = rows.filter({ has: page.getByRole('button', { name: `Select controller ${name}` }) });
    await expect(row).toHaveCount(1);
    const cells = row.getByRole('cell');
    await expect(cells.nth(1)).toHaveText(protocol);
    await expect(cells.nth(2)).toHaveText('127.0.0.1');
    await expect(cells.nth(3)).toHaveText('1');
    await expect(row.getByRole('button', { name: `Output enabled: ${name}` })).toHaveAttribute('aria-pressed', 'true');
  };
  await expectRow('Roofline sACN', 'sACN');
  await expectRow('Matrix top Art-Net', 'Art-Net');
  await expectRow('Matrix bottom DDP', 'DDP');
  await expect(page.getByText('3 configured', { exact: false })).toBeVisible();

  // Disabling a controller is an undoable document edit the engine applies.
  await page.getByRole('button', { name: 'Output enabled: Matrix bottom DDP' }).click();
  await expect(page.getByRole('button', { name: 'Output enabled: Matrix bottom DDP' })).toHaveAttribute(
    'aria-pressed',
    'false',
  );
  await palette(page, 'Show History panel');
  await expect(undoHistory(page)).toHaveCount(1);
  await page.locator('body').click({ position: { x: 2, y: 2 } });
  await page.keyboard.press('Control+z');
  await expect(page.getByRole('button', { name: 'Output enabled: Matrix bottom DDP' })).toHaveAttribute(
    'aria-pressed',
    'true',
  );
  expect(errors).toEqual([]);
});

test('a master fader drag changes the engine value and the rendered pixels, as one undo step', async ({
  page,
  engine,
  probe,
}) => {
  const errors = trackErrors(page);
  await openStudio(page, engine, 'perform');
  await expect
    .poll(() => probe.frame?.count ?? 0, { message: 'the engine streams every pixel' })
    .toBe(FIRST_LIGHT_PIXELS);
  await expect.poll(() => probe.brightness ?? 0, { message: 'the show renders lit pixels' }).toBeGreaterThan(0);
  expect(await probe.docGet(MASTER_DOC)).toBe(1);

  // While dragging, live values go straight to Render: the LEDs are dark before the gesture ends.
  const master = masterFader(page);
  await dragFaderToBottom(page, master, async () => {
    await expect.poll(() => probe.brightness, { message: 'LEDs follow the fader during the drag' }).toBe(0);
  });
  await expect(master).toHaveAttribute('aria-valuenow', '0');
  await expect.poll(() => probe.docGet(MASTER_DOC), { message: 'the gesture commits to the document' }).toBe(0);
  await expect(projectButton(page)).toHaveAccessibleName('Project: First Light (unsaved changes)');

  // The whole drag is ONE history entry.
  await palette(page, 'Show History panel');
  await expect(undoHistory(page)).toHaveCount(1);
  await expect(undoHistory(page).first()).toContainText('Set intensity');

  // A keyboard step on the fader (End = full) is a second entry.
  await master.focus();
  await master.press('End');
  await expect(master).toHaveAttribute('aria-valuenow', '1');
  await expect.poll(() => probe.docGet(MASTER_DOC)).toBe(1);
  await expect.poll(() => probe.brightness ?? 0).toBeGreaterThan(0);
  await expect(undoHistory(page)).toHaveCount(2);
  expect(errors).toEqual([]);
});

test('undo and redo from the palette and the keyboard reach the engine', async ({ page, engine, probe }) => {
  const errors = trackErrors(page);
  await openStudio(page, engine, 'perform');
  await expect.poll(() => probe.brightness ?? 0).toBeGreaterThan(0);
  const master = masterFader(page);
  await dragFaderToBottom(page, master);
  await expect.poll(() => probe.docGet(MASTER_DOC)).toBe(0);
  await expect.poll(() => probe.brightness).toBe(0);

  // Undo and redo are offered only while the engine's history allows them, so each step waits
  // until the history (shown in the History panel) has caught up, as a user sees it before
  // pressing on.
  await palette(page, 'Show History panel');
  const history = page.getByRole('list', { name: 'Undo history' });
  const redoEntries = history.getByRole('button', { name: /^Redo to / });
  await expect(history.getByRole('button', { name: /^Revert to / })).toHaveCount(1);

  // Palette.
  await palette(page, 'Undo');
  await expect(master).toHaveAttribute('aria-valuenow', '1');
  await expect(redoEntries).toHaveCount(1);
  await expect.poll(() => probe.docGet(MASTER_DOC)).toBe(1);
  await expect.poll(() => probe.brightness ?? 0).toBeGreaterThan(0);
  await palette(page, 'Redo');
  await expect(master).toHaveAttribute('aria-valuenow', '0');
  await expect(redoEntries).toHaveCount(0);
  await expect.poll(() => probe.docGet(MASTER_DOC)).toBe(0);
  await expect.poll(() => probe.brightness).toBe(0);

  // Shortcuts, with the focus outside any text field: Ctrl+Z, Ctrl+Shift+Z and Ctrl+Y.
  await page.locator('body').click({ position: { x: 2, y: 2 } });
  await page.keyboard.press('Control+z');
  await expect(master).toHaveAttribute('aria-valuenow', '1');
  await expect(redoEntries).toHaveCount(1);
  await expect.poll(() => probe.docGet(MASTER_DOC)).toBe(1);
  await page.keyboard.press('Control+Shift+z');
  await expect(master).toHaveAttribute('aria-valuenow', '0');
  await expect(redoEntries).toHaveCount(0);
  await expect.poll(() => probe.docGet(MASTER_DOC)).toBe(0);
  await page.keyboard.press('Control+z');
  await expect(master).toHaveAttribute('aria-valuenow', '1');
  await expect(redoEntries).toHaveCount(1);
  await expect.poll(() => probe.docGet(MASTER_DOC)).toBe(1);
  await page.keyboard.press('Control+y');
  await expect(master).toHaveAttribute('aria-valuenow', '0');
  await expect.poll(() => probe.docGet(MASTER_DOC)).toBe(0);
  await expect.poll(() => probe.brightness).toBe(0);
  expect(errors).toEqual([]);
});

test('muting a track darkens exactly the pixels only that track lights', async ({ page, engine, probe }) => {
  const errors = trackErrors(page);
  await openStudio(page, engine, 'perform');
  const region = (range: readonly [number, number]) => () => {
    const f = probe.frame;
    return f?.count === FIRST_LIGHT_PIXELS ? sumRange(f, range[0], range[1]) : null;
  };
  await expect.poll(region(ROOFLINE), { message: 'the roofline is lit' }).toBeGreaterThan(0);

  // Rainbow chase lights every pixel; Matrix sparkle is masked to the matrix (RUNNING.md §2).
  // Muting the rainbow leaves the roofline dark and the matrix sparkling.
  const mute = page.getByRole('button', { name: 'Mute Rainbow chase' });
  await mute.click();
  await expect(mute).toHaveAttribute('aria-pressed', 'true');
  await expect.poll(() => probe.docGet('/mixer/tracks/01JFG000000000000000TR0001/mixer/mute')).toBe(true);
  await expect.poll(region(ROOFLINE), { message: 'the muted track no longer lights the roofline' }).toBe(0);
  await expect.poll(region(MATRIX), { message: 'the other track still lights the matrix' }).toBeGreaterThan(0);

  // Muting the sparkle too: everything is dark. Unmuting the rainbow lights the roofline again.
  await page.getByRole('button', { name: 'Mute Matrix sparkle' }).click();
  await expect.poll(() => probe.brightness).toBe(0);
  await mute.click();
  await expect(mute).toHaveAttribute('aria-pressed', 'false');
  await expect.poll(region(ROOFLINE)).toBeGreaterThan(0);
  expect(errors).toEqual([]);
});

test('save writes the project; a page reload and reopening show the saved state', async ({ page, engine, probe }) => {
  const errors = trackErrors(page);
  await openStudio(page, engine, 'perform');
  const master = masterFader(page);
  await dragFaderToBottom(page, master);
  await expect.poll(() => probe.docGet(MASTER_DOC)).toBe(0);
  await expect(projectButton(page)).toHaveAccessibleName('Project: First Light (unsaved changes)');

  await page.keyboard.press('Control+s');
  await expect(projectButton(page)).toHaveAccessibleName('Project: First Light');
  const mixer: unknown = JSON.parse(readFileSync(join(engine.project, 'performance/mixer.json'), 'utf8'));
  expect(mixer).toMatchObject({ master: { intensity: 0 } });

  await page.reload();
  await expect(masterFader(page)).toHaveAttribute('aria-valuenow', '0', { timeout: 20_000 });
  await expect(projectButton(page)).toHaveAccessibleName('Project: First Light');
  expect(await probe.status()).toMatchObject({ dirty: false });

  // Light it again (not saved), then reopen the project from the Open dialog: the saved (dark)
  // master returns, with a fresh history.
  await masterFader(page).focus();
  await masterFader(page).press('End');
  await expect.poll(() => probe.brightness ?? 0).toBeGreaterThan(0);
  await expect(projectButton(page)).toHaveAccessibleName('Project: First Light (unsaved changes)');
  await palette(page, 'Open project');
  const dialog = page.getByRole('dialog', { name: 'Open project' });
  await dialog.getByLabel('Project path on the engine').fill(engine.project);
  await dialog.getByRole('button', { name: 'Open' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(masterFader(page)).toHaveAttribute('aria-valuenow', '0');
  await expect.poll(() => probe.brightness).toBe(0);
  await expect(page.getByRole('list', { name: 'Undo history' })).toHaveCount(0);
  await expect(projectButton(page)).toHaveAccessibleName('Project: First Light');
  expect(errors).toEqual([]);
});

test('a second tab sees the first tab’s edits live and can undo them', async ({ page, context, engine, probe }) => {
  const errors = trackErrors(page);
  await openStudio(page, engine, 'perform');
  const other = await context.newPage();
  const otherErrors = trackErrors(other);
  await openStudio(other, engine, 'perform');

  const opacity = (p: typeof page) => p.getByRole('slider', { name: 'Matrix sparkle opacity' });
  await expect(opacity(other)).toHaveAttribute('aria-valuetext', '90%');

  // Tab 1 drags the master down: tab 2's fader follows (doc.patch), the engine renders black.
  await dragFaderToBottom(page, masterFader(page));
  await expect(masterFader(other)).toHaveAttribute('aria-valuenow', '0');
  await expect.poll(() => probe.brightness).toBe(0);

  // Tab 1 sets the sparkle opacity from the keyboard: tab 2 follows.
  await opacity(page).focus();
  await opacity(page).press('Home');
  await expect(opacity(other)).toHaveAttribute('aria-valuetext', '0%');

  // The project is shared: tab 2 sees it dirty, and its undo reverts tab 1's last edit everywhere.
  await expect(projectButton(other)).toHaveAccessibleName('Project: First Light (unsaved changes)');
  await other.bringToFront();
  await palette(other, 'Show History panel');
  await expect(undoHistory(other)).toHaveCount(2);
  await other.locator('body').click({ position: { x: 2, y: 2 } });
  await other.keyboard.press('Control+z');
  await expect(opacity(page)).toHaveAttribute('aria-valuetext', '90%');
  await expect(opacity(other)).toHaveAttribute('aria-valuetext', '90%');
  await expect(masterFader(page)).toHaveAttribute('aria-valuenow', '0');
  expect(errors).toEqual([]);
  expect(otherErrors).toEqual([]);
});
