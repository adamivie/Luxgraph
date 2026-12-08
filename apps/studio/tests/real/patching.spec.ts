import { LuxRecv } from './fixtures/luxRecv';
import { dragFaderToBottom, expect, masterFader, openStudio, test, trackErrors } from './fixtures/test';

/**
 * Output mode against the real engine and the real wire (09 patching UI):
 * a test pattern started from the Output toolbar lights the LEDs even with
 * the master at zero (overlays sit after the mixer), the active-tests chip
 * tracks the engine's overlay list and Esc stops it, the Output blackout
 * blacks the wire and reports the engine's confirmation, and address lookup
 * answers from the engine's patch service.
 */

test('test pattern, tests chip, Output blackout and find reach the real engine and the wire', async ({
  page,
  engine,
}) => {
  const errors = trackErrors(page);
  const recv = await LuxRecv.start(engine);
  try {
    await openStudio(page, engine, 'perform');
    await page.getByRole('button', { name: 'Arm outputs' }).click();
    await expect
      .poll(() => recv.latest()?.sum ?? 0, { message: `lux-recv receives lit frames\n${recv.log()}`, timeout: 15_000 })
      .toBeGreaterThan(0);

    // Master to zero: the show goes black on the wire.
    await dragFaderToBottom(page, masterFader(page));
    await expect.poll(() => recv.latest()?.sum, { message: 'black frames on the wire' }).toBe(0);

    // Output mode: a solid red test pattern on every output, at the default 100 %.
    await page.keyboard.press('Control+5');
    await expect(page.getByRole('table', { name: 'Controllers' })).toBeVisible();
    await page.getByRole('button', { name: 'Test pattern' }).click();
    const menu = page.getByRole('dialog', { name: 'Test pattern' });
    await menu.getByLabel('Scope').selectOption({ label: 'All outputs' });
    await menu.getByLabel('Pattern').selectOption({ label: 'Red' });
    await expect(menu.getByLabel('Level')).toHaveValue('100');
    await menu.getByRole('button', { name: 'Start', exact: true }).click();
    await expect
      .poll(() => recv.latest()?.sum ?? 0, { message: `the test pattern lights the wire\n${recv.log()}` })
      .toBeGreaterThan(0);
    const chip = page.getByRole('button', { name: /Tests running/ });
    await expect(chip).toBeVisible();

    // Esc stops every test: the engine drops the overlay and the wire is black again.
    // (The first Esc closes the menu, the second reaches the Output action.)
    await page.keyboard.press('Escape');
    await expect(menu).toHaveCount(0);
    await page.keyboard.press('Escape');
    await expect(chip).toHaveCount(0);
    await expect.poll(() => recv.latest()?.sum, { message: 'stopping the test returns to the (black) show' }).toBe(0);

    // Master back up, then the Output blackout: black on the wire, confirmed by the engine.
    await page.keyboard.press('Control+3');
    await masterFader(page).focus();
    await masterFader(page).press('End');
    await expect.poll(() => recv.latest()?.sum ?? 0).toBeGreaterThan(0);
    await page.keyboard.press('Control+5');
    const blackout = page.getByRole('button', { name: 'Output blackout' });
    await blackout.click();
    await expect(blackout).toHaveAttribute('aria-pressed', 'true');
    await expect(page.locator('[data-blackout-status]')).toHaveText('Confirmed');
    await expect.poll(() => recv.latest()?.sum, { message: 'Output blackout sends black' }).toBe(0);
    await blackout.click();
    await expect(blackout).toHaveAttribute('aria-pressed', 'false');
    await expect.poll(() => recv.latest()?.sum ?? 0).toBeGreaterThan(0);

    // Find: the engine's patch service answers for the first patched address.
    const find = page.getByRole('textbox', { name: 'Find address' });
    await find.fill('U1.1');
    await find.press('Enter');
    await expect(page.getByRole('region', { name: 'Address readout' })).toContainText(/pixel 1\b/);
    await find.fill('U63999.1');
    await find.press('Enter');
    await expect(page.getByRole('region', { name: 'Address readout' })).toContainText(
      'Nothing is patched at this address',
    );
    await find.blur();
    await page.keyboard.press('Escape');
    expect(errors).toEqual([]);
  } finally {
    await recv.stop();
  }
});
