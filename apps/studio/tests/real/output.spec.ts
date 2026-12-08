import { LuxRecv } from './fixtures/luxRecv';
import { dragFaderToBottom, expect, masterFader, openStudio, test, trackErrors } from './fixtures/test';

/**
 * The LEDs themselves: the engine's real UDP output (sACN, Art-Net and DDP on
 * loopback, RUNNING.md §2), received by `tools/lux-recv`. Output starts
 * disarmed; arming from the Studio's safety cluster makes packets flow, the
 * master fader and blackout change what goes out on the wire, and disarming
 * stops it.
 */

test('arming from the Studio sends the show over sACN, Art-Net and DDP; the fader and blackout reach the wire', async ({
  page,
  engine,
}) => {
  const errors = trackErrors(page);
  const recv = await LuxRecv.start(engine);
  try {
    await openStudio(page, engine, 'perform');
    await expect(page.getByRole('group', { name: 'Safety' })).toContainText('Safe');

    // Disarmed: nothing on the wire.
    await page.waitForTimeout(500);
    expect(recv.frames(), recv.log()).toBe(0);

    await page.getByRole('button', { name: 'Arm outputs' }).click();
    await expect(page.getByRole('button', { name: 'Disarm outputs' })).toHaveAttribute('aria-pressed', 'true');
    await expect
      .poll(() => recv.latest()?.sum ?? 0, { message: `lux-recv receives lit frames\n${recv.log()}`, timeout: 15_000 })
      .toBeGreaterThan(0);

    // Every controller is healthy once packets flow (the `devices` topic).
    await page.keyboard.press('Control+5');
    const table = page.getByRole('table', { name: 'Controllers' });
    await expect(table.getByRole('row')).toHaveCount(4);
    for (const name of ['Roofline sACN', 'Matrix top Art-Net', 'Matrix bottom DDP']) {
      const row = table
        .getByRole('row')
        .filter({ has: page.getByRole('button', { name: `Select controller ${name}` }) });
      await expect(row.getByRole('cell').nth(4)).toContainText('Sending', { timeout: 10_000 });
    }
    await expect(page.getByText('3 configured · 3 sending')).toBeVisible();
    await page.keyboard.press('Control+3');

    // The master fader to zero: the wire goes black.
    await dragFaderToBottom(page, masterFader(page));
    await expect.poll(() => recv.latest()?.sum, { message: 'black frames on the wire' }).toBe(0);
    await masterFader(page).focus();
    await masterFader(page).press('End');
    await expect.poll(() => recv.latest()?.sum ?? 0).toBeGreaterThan(0);

    // Blackout from the safety cluster: black on the wire, then the show again.
    const blackout = page.getByRole('button', { name: 'BLACKOUT', exact: true });
    await blackout.click();
    await expect(blackout).toHaveAttribute('aria-pressed', 'true');
    await expect.poll(() => recv.latest()?.sum, { message: 'blackout sends black' }).toBe(0);
    await blackout.click();
    await expect(blackout).toHaveAttribute('aria-pressed', 'false');
    await expect.poll(() => recv.latest()?.sum ?? 0).toBeGreaterThan(0);

    // Disarm: the stream of frames stops.
    await page.getByRole('button', { name: 'Disarm outputs' }).click();
    await expect(page.getByRole('button', { name: 'Arm outputs' })).toHaveAttribute('aria-pressed', 'false');
    await page.waitForTimeout(500);
    const stopped = recv.frames();
    await page.waitForTimeout(1000);
    expect(recv.frames()).toBe(stopped);
    expect(errors).toEqual([]);
  } finally {
    await recv.stop();
  }
});
