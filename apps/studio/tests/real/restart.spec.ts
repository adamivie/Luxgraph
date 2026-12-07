import { EngineProbe } from './fixtures/probe';
import {
  dragFaderToBottom,
  expect,
  expectLive,
  masterFader,
  openStudio,
  palette,
  projectButton,
  reconnectBanner,
  test,
  trackErrors,
} from './fixtures/test';

/**
 * Engine restarts under an open Studio (07 §4.2): the page shows the
 * reconnect banner over the still-usable workspace, finds the relaunched
 * engine on the same port by itself (a fresh local session: the old session
 * token died with the old process), resynchronises the document and carries
 * on. A crash (SIGKILL) keeps unsaved edits through the autosave journal
 * (01 §16); a clean stop keeps what was saved.
 */

const MASTER_DOC = '/mixer/master/intensity';
const SPARKLE_OPACITY = 'Matrix sparkle opacity';

/**
 * Errors from the app itself. While the engine is down the browser logs its own failed
 * connection attempts (`WebSocket connection to … failed`, `net::ERR_CONNECTION_REFUSED`);
 * those are the environment, not the app.
 */
function appErrors(errors: readonly string[]): string[] {
  return errors.filter(
    (e) => !/WebSocket connection to .* failed|ERR_CONNECTION_REFUSED|Failed to load resource/.test(e),
  );
}

test('a crashed engine: reconnect banner, relaunch, the Studio recovers with the unsaved edit', async ({
  page,
  engine,
}) => {
  const errors = trackErrors(page);
  await openStudio(page, engine, 'perform');
  const master = masterFader(page);
  await dragFaderToBottom(page, master);
  await expect(master).toHaveAttribute('aria-valuenow', '0');
  await expect(projectButton(page)).toHaveAccessibleName('Project: First Light (unsaved changes)');
  // The edit is journaled before the reply (RUNNING.md §7): wait until the engine has it.
  {
    const probe = await EngineProbe.connect(engine);
    await expect.poll(() => probe.docGet(MASTER_DOC)).toBe(0);
    probe.close();
  }

  const exit = await engine.crash();
  expect(exit.signal).toBe('SIGKILL');
  await expect(reconnectBanner(page)).toBeVisible({ timeout: 15_000 });
  // The workspace stays usable (07 §4.2): the mixer is still there while disconnected.
  await expect(master).toBeVisible();

  await engine.relaunch();
  await expectLive(page, 30_000);
  // Recovered from the autosave journal: the edit is back, still unsaved.
  await expect(masterFader(page)).toHaveAttribute('aria-valuenow', '0');
  await expect(projectButton(page)).toHaveAccessibleName('Project: First Light (unsaved changes)');

  // And the session works: a new edit reaches the relaunched engine.
  const opacity = page.getByRole('slider', { name: SPARKLE_OPACITY });
  await opacity.focus();
  await opacity.press('Home');
  const probe = await EngineProbe.connect(engine);
  try {
    await expect.poll(() => probe.docGet('/mixer/tracks/01JFG000000000000000TR0002/mixer/opacity')).toBe(0);
    expect(await probe.docGet(MASTER_DOC)).toBe(0);
  } finally {
    probe.close();
  }
  expect(appErrors(errors)).toEqual([]);
});

test('a clean restart: the Studio reconnects to the saved project', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await openStudio(page, engine, 'perform');
  const master = masterFader(page);
  await dragFaderToBottom(page, master);
  await expect(projectButton(page)).toHaveAccessibleName('Project: First Light (unsaved changes)');
  await page.keyboard.press('Control+s');
  await expect(projectButton(page)).toHaveAccessibleName('Project: First Light');
  // An unsaved edit after the save is dropped by a clean stop (no recovery after a clean shutdown).
  const opacity = page.getByRole('slider', { name: SPARKLE_OPACITY });
  await opacity.focus();
  await opacity.press('Home');
  await expect(projectButton(page)).toHaveAccessibleName('Project: First Light (unsaved changes)');

  const exit = await engine.stop('SIGTERM');
  expect(exit.code).toBe(0);
  await expect(reconnectBanner(page)).toBeVisible({ timeout: 15_000 });

  await engine.relaunch();
  await expectLive(page, 30_000);
  await expect(masterFader(page)).toHaveAttribute('aria-valuenow', '0');
  await expect(page.getByRole('slider', { name: SPARKLE_OPACITY })).toHaveAttribute('aria-valuetext', '90%');
  await expect(projectButton(page)).toHaveAccessibleName('Project: First Light');
  // The new engine starts with an empty history: nothing of the old session's undo state remains.
  await palette(page, 'Show History panel');
  await expect(page.getByText('Nothing to undo yet', { exact: false })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Undo', exact: true })).toHaveAttribute('aria-disabled', 'true');
  await expect(page.getByText(/^Last: /)).toHaveCount(0);
  expect(appErrors(errors)).toEqual([]);
});
