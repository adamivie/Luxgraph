import { type Browser, type Page } from '@playwright/test';

import { type EngineProcess } from './fixtures/engine';
import { LuxRecv } from './fixtures/luxRecv';
import { type EngineProbe } from './fixtures/probe';
import { expect, expectLive, openStudio, palette, test, trackErrors, undoHistory } from './fixtures/test';

/**
 * Perform and Show (basic) against the real engine (07 §11, §14; 07 §27.6
 * exit tests 3, 7 and 12; docs/dev/M1c-frontend.md §9):
 *
 * - a channel-strip opacity drag streams `live.set` while it moves and
 *   commits one document edit on release (one undo entry, undo restores);
 * - the blend menu and mute are document edits the engine applies, and a
 *   muted show is black on the wire;
 * - meters and clips say they are not served / read-only while the engine
 *   does not advertise `meters.v1` / `clips.v1`;
 * - the show lock (`sys.config.set`, B9) set from Show mode moves another
 *   client to Show (W6): editing views and undo are refused with the reason,
 *   Show's live overrides still work; unlocking offers the way back;
 * - entering Show stops a test pattern left on (07 §19.6 item 7);
 * - Show's Blackout blacks the wire and releases it.
 */

const RAINBOW = '01JFG000000000000000TR0001';
const SPARKLE = '01JFG000000000000000TR0002';
const mixerPath = (track: string, field: string): string => `/mixer/tracks/${track}/mixer/${field}`;

/** Drags a vertical fader down by `fraction` of its height in small steps (one gesture). */
async function dragFaderDown(page: Page, name: string, fraction: number, during?: () => Promise<void>): Promise<void> {
  const fader = page.getByRole('slider', { name });
  const box = await fader.boundingBox();
  if (box === null) throw new Error(`${name} has no layout box`);
  const x = box.x + box.width / 2;
  const y0 = box.y + 6;
  await page.mouse.move(x, y0);
  await page.mouse.down();
  const steps = 10;
  for (let i = 1; i <= steps; i++) await page.mouse.move(x, y0 + (box.height * fraction * i) / steps);
  if (during !== undefined) await during();
  await page.mouse.up();
}

/** A second browser profile paired as an editor through a launch link (`#pair=`), like a FOH laptop. */
async function editorPage(browser: Browser, engine: EngineProcess, probe: EngineProbe, path: string): Promise<Page> {
  const pairing = (await probe.call('auth.pairing.start', { role: 'editor', name: 'FOH editor' })) as { code: string };
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, colorScheme: 'dark' });
  const page = await ctx.newPage();
  await page.goto(`${engine.url}${path}#pair=${pairing.code}`);
  await expectLive(page);
  return page;
}

test('Perform: an opacity drag is live while it moves and one undo entry; blend and mute reach the engine and the wire', async ({
  page,
  engine,
  probe,
}) => {
  const errors = trackErrors(page);
  const recv = await LuxRecv.start(engine);
  try {
    await openStudio(page, engine, 'perform');
    await expect(page.getByTestId('perform-mode')).toBeVisible();
    await page.getByRole('button', { name: 'Arm outputs' }).click();
    await expect
      .poll(() => recv.latest()?.sum ?? 0, { message: `lux-recv receives lit frames\n${recv.log()}`, timeout: 15_000 })
      .toBeGreaterThan(0);

    // Opacity: during the drag the document keeps its value (live.set only); release commits once.
    const before = probe.brightness ?? 0;
    expect(before).toBeGreaterThan(0);
    await dragFaderDown(page, 'Rainbow chase opacity', 0.6, async () => {
      expect(await probe.docGet(mixerPath(RAINBOW, 'opacity')), 'no document edit mid-gesture').toBe(1);
      await expect
        .poll(() => probe.brightness ?? before, { message: 'the live value already changes the render' })
        .toBeLessThan(before);
    });
    await expect.poll(async () => Number(await probe.docGet(mixerPath(RAINBOW, 'opacity')))).toBeLessThan(0.6);
    await palette(page, 'Show History panel');
    await expect(undoHistory(page)).toHaveCount(1);

    // Blend mode from the strip's menu: a document edit.
    await page.getByRole('button', { name: 'Matrix sparkle blend mode: Screen' }).click();
    await page.getByRole('menuitemradio', { name: 'Multiply' }).click();
    await expect.poll(() => probe.docGet(mixerPath(SPARKLE, 'blend'))).toBe('Multiply');
    await expect(page.getByRole('button', { name: 'Matrix sparkle blend mode: Multiply' })).toBeVisible();
    await expect(undoHistory(page)).toHaveCount(2);

    // Undo both from the palette: the engine has the original values back, the fader follows.
    await palette(page, 'Undo');
    await expect.poll(() => probe.docGet(mixerPath(SPARKLE, 'blend'))).toBe('Screen');
    await palette(page, 'Undo');
    await expect.poll(() => probe.docGet(mixerPath(RAINBOW, 'opacity'))).toBe(1);
    await expect(page.getByRole('slider', { name: 'Rainbow chase opacity' })).toHaveAttribute('aria-valuenow', '1');

    // Mute both tracks: the engine renders black and the wire goes dark.
    for (const track of ['Rainbow chase', 'Matrix sparkle']) {
      const mute = page.getByRole('button', { name: `Mute ${track}`, exact: true });
      await mute.click();
      await expect(mute).toHaveAttribute('aria-pressed', 'true');
    }
    await expect.poll(() => probe.docGet(mixerPath(RAINBOW, 'mute'))).toBe(true);
    await expect.poll(() => recv.latest()?.sum, { message: 'a muted show is black on the wire' }).toBe(0);
    await page.getByRole('button', { name: 'Mute Rainbow chase', exact: true }).click();
    await expect.poll(() => recv.latest()?.sum ?? 0, { message: 'unmuting lights the wire again' }).toBeGreaterThan(0);

    // Meters and clip launch follow what the engine advertises (meters.v1 / clips.v1): without
    // them Perform says so instead of showing dead meters or launch buttons.
    const perform = page.getByTestId('perform-mode');
    if (probe.serverFeatures.includes('meters.v1')) await expect(perform.getByText('not served')).toHaveCount(0);
    else await expect(perform.getByText('not served')).toBeVisible();
    if (!probe.serverFeatures.includes('clips.v1')) await expect(perform.getByText('read-only')).toBeVisible();
    expect(errors).toEqual([]);
  } finally {
    await recv.stop();
  }
});

test('Show: the show lock refuses another client’s edits until it is released; Blackout reaches the wire', async ({
  page,
  engine,
  probe,
  browser,
}) => {
  const errors = trackErrors(page);
  const recv = await LuxRecv.start(engine);
  try {
    // A test pattern left on in Output: entering Show stops it (07 §19.6 item 7).
    await openStudio(page, engine, 'output');
    await page.getByRole('button', { name: 'Test pattern' }).click();
    const menu = page.getByRole('dialog', { name: 'Test pattern' });
    await menu.getByLabel('Pattern').selectOption({ label: 'Red' });
    await menu.getByRole('button', { name: 'Start', exact: true }).click();
    await expect.poll(async () => ((await probe.status())['overlays'] as unknown[] | undefined)?.length ?? 0).toBe(1);
    await page.keyboard.press('Escape');
    await expect(menu).toHaveCount(0);
    await page.keyboard.press('Control+6');
    await expect(page.getByTestId('show-mode')).toBeVisible();
    await expect(page.getByText('Show mode stopped 1 test pattern.')).toBeVisible();
    await expect
      .poll(async () => ((await probe.status())['overlays'] as unknown[] | undefined)?.length ?? 0, {
        message: 'the engine drops the overlay',
      })
      .toBe(0);
    await probe.watchLive();
    const editor = await editorPage(browser, engine, probe, 'perform');
    await expect(editor.getByTestId('perform-mode')).toBeVisible();
    // The editor makes one document edit first, so it has something to undo under the lock.
    const initial = await probe.docGet(mixerPath(SPARKLE, 'opacity'));
    await dragFaderDown(editor, 'Matrix sparkle opacity', 0.4);
    await expect.poll(() => probe.docGet(mixerPath(SPARKLE, 'opacity'))).not.toEqual(initial);
    const opacity = await probe.docGet(mixerPath(SPARKLE, 'opacity'));

    // The owner (admin) locks the show from Show mode: the engine reports the lock in its status.
    await page.getByRole('button', { name: 'Lock show' }).click();
    await expect(page.getByRole('button', { name: 'Unlock show' })).toHaveAttribute('aria-pressed', 'true');
    await expect.poll(async () => (await probe.status())['show_lock'] ?? null).not.toBeNull();

    // W6: the editor is moved to Show; editing views are unavailable and say why.
    await expect(editor.getByTestId('show-mode')).toBeVisible();
    await expect(editor.getByText(/Show locked by .*Edits are refused until an admin unlocks the show/)).toBeVisible();
    await editor.keyboard.press('Control+1');
    await expect(editor.getByText(/Stage is not available: show locked by/).first()).toBeVisible();
    await expect(editor.getByTestId('show-mode')).toBeVisible();

    // Undo is a document edit: refused with the reason, the document keeps the edit.
    await editor.keyboard.press('Control+z');
    await expect(editor.getByText(/Undo refused: show locked by/).first()).toBeVisible();
    expect(await probe.docGet(mixerPath(SPARKLE, 'opacity'))).toEqual(opacity);

    // Show controls are live overrides, which the lock allows: no document edit.
    await editor
      .getByRole('group', { name: 'Tracks' })
      .getByRole('button', { name: 'Mute Rainbow chase', exact: true })
      .click();
    await expect.poll(() => probe.isLive(`/tracks/${RAINBOW}/mixer/mute`)).toBe(true);
    expect(await probe.docGet(mixerPath(RAINBOW, 'mute'))).not.toBe(true);
    await editor
      .getByRole('group', { name: 'Tracks' })
      .getByRole('button', { name: 'Mute Rainbow chase', exact: true })
      .click();

    // The admin holds the show_lock permission; its Show mutes are live overrides too.
    const ownerMute = page
      .getByRole('group', { name: 'Tracks' })
      .getByRole('button', { name: 'Mute Matrix sparkle', exact: true });
    await ownerMute.click();
    await expect.poll(() => probe.isLive(`/tracks/${SPARKLE}/mixer/mute`)).toBe(true);
    await ownerMute.click();

    // Unlock: the editor is told and offered its way back; undo goes through.
    await page.getByRole('button', { name: 'Unlock show' }).click();
    await expect(editor.getByText(/Show unlocked by/).first()).toBeVisible();
    await editor.getByRole('button', { name: 'Back to Perform' }).click();
    await expect(editor.getByTestId('perform-mode')).toBeVisible();
    await editor.keyboard.press('Control+z');
    await expect.poll(() => probe.docGet(mixerPath(SPARKLE, 'opacity'))).toEqual(initial);
    await editor.context().close();

    // Show's Blackout: arm from the safety cluster, then black on the wire and back.
    await page.getByRole('button', { name: 'Arm outputs' }).click();
    await expect
      .poll(() => recv.latest()?.sum ?? 0, { message: `lux-recv receives lit frames\n${recv.log()}`, timeout: 15_000 })
      .toBeGreaterThan(0);
    const safety = page.getByRole('group', { name: 'Show safety' });
    await safety.getByRole('button', { name: 'Blackout' }).click();
    await expect(safety.getByRole('button', { name: 'Release blackout' })).toHaveAttribute('aria-pressed', 'true');
    await expect.poll(() => recv.latest()?.sum, { message: 'Show blackout sends black' }).toBe(0);
    await safety.getByRole('button', { name: 'Release blackout' }).click();
    await expect.poll(() => recv.latest()?.sum ?? 0).toBeGreaterThan(0);
    expect(errors).toEqual([]);
  } finally {
    await recv.stop();
  }
});
