import { readFile } from 'node:fs/promises';

import { type Browser, type Locator, type Page } from '@playwright/test';

import { type EngineProcess } from './fixtures/engine';
import { type EngineProbe } from './fixtures/probe';
import { WsProxy } from './fixtures/wsProxy';
import { expect, expectLive, openStudio, palette, projectButton, reconnectBanner, test } from './fixtures/test';

/**
 * 07 §27.6 exit tests 1 and 3–7 against the real engine (docs/dev/M1c-A2.md §3.2–§3.7):
 *
 * 1. the Studio's mirror, saved with "Download document snapshot", deep-equals `doc.snapshot`;
 * 3. Show mode makes no undo entries and no document edits: live overrides with the `L` badge;
 * 4. a WebSocket dropped mid-gesture: the edit reverts after the engine's grace, Show holds;
 * 5. a short drop resumes (missed changes caught up), a drop past the keep window re-synchronizes;
 * 6. preemption names the holder ("Held by FOH editor");
 * 7. (perform.spec.ts) the show lock moves other clients to Show.
 *
 * W7 (meters) is here too; clips and their live thumbnails are in clips.spec.ts.
 *
 * The socket is cut in a loopback proxy ({@link WsProxy}): the net worker's socket is not
 * visible to `routeWebSocket`, and the engine must see a plain disconnect.
 */

const RAINBOW = '01JFG000000000000000TR0001';
const SPARKLE = '01JFG000000000000000TR0002';
const mixerPath = (track: string, field: string): string => `/mixer/tracks/${track}/mixer/${field}`;
const liveTrack = (track: string, field: string): string => `/tracks/${track}/mixer/${field}`;
const MASTER_LIVE = '/master/intensity';

/** Starts a vertical fader drag at its top and moves it down by `fraction`; `release` ends it. */
async function dragFader(page: Page, name: string, fraction: number, release = true): Promise<void> {
  const fader = page.getByRole('slider', { name });
  const box = await fader.boundingBox();
  if (box === null) throw new Error(`${name} has no layout box`);
  const x = box.x + box.width / 2;
  const y0 = box.y + 6;
  await page.mouse.move(x, y0);
  await page.mouse.down();
  for (let i = 1; i <= 10; i++) await page.mouse.move(x, y0 + (box.height * fraction * i) / 10);
  if (release) await page.mouse.up();
}

async function sliderValue(page: Page, name: string): Promise<number> {
  return Number(await page.getByRole('slider', { name }).getAttribute('aria-valuenow'));
}

/** Saves the mirror through the palette command and reads the file. */
async function downloadSnapshot(
  page: Page,
): Promise<{ readonly file: string; readonly rev: number; readonly doc: unknown }> {
  const download = page.waitForEvent('download');
  await palette(page, 'Download document snapshot');
  const file = await download;
  const body = JSON.parse(await readFile(await file.path(), 'utf8')) as { rev: number; doc: unknown };
  return { file: file.suggestedFilename(), rev: body.rev, doc: body.doc };
}

/** A Studio page reached through a {@link WsProxy}, so the test can cut its engine socket. */
async function proxiedStudio(
  browser: Browser,
  engine: EngineProcess,
  path: string,
): Promise<{ page: Page; net: WsProxy }> {
  const net = await WsProxy.start(engine);
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, colorScheme: 'dark' });
  const page = await ctx.newPage();
  await openStudio(page, net, path);
  return { page, net };
}

/** Opens the Engine connection dialog from the Project menu. */
async function openConnection(page: Page): Promise<Locator> {
  await projectButton(page).click();
  await page.getByRole('menuitem', { name: 'Engine connection…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Engine connection' });
  await expect(dialog).toBeVisible();
  return dialog;
}

async function lastReconnect(page: Page): Promise<string> {
  const dialog = await openConnection(page);
  const text = (await dialog.getByTestId('last-reconnect').textContent()) ?? '';
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  return text;
}

/** A second browser profile paired as an editor through a launch link, named "FOH editor". */
async function editorPage(browser: Browser, engine: EngineProcess, probe: EngineProbe, path: string): Promise<Page> {
  const pairing = (await probe.call('auth.pairing.start', { role: 'editor', name: 'FOH editor' })) as { code: string };
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, colorScheme: 'dark' });
  const page = await ctx.newPage();
  await page.goto(`${engine.url}${path}#pair=${pairing.code}`);
  await expectLive(page);
  const dialog = await openConnection(page);
  const name = dialog.getByRole('textbox', { name: 'Your name' });
  await name.fill('FOH editor');
  await name.press('Enter');
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  return page;
}

test('exit 1: the downloaded mirror deep-equals the engine’s doc.snapshot after a session of edits', async ({
  page,
  engine,
  probe,
}) => {
  await openStudio(page, engine, 'perform');
  await dragFader(page, 'Rainbow chase opacity', 0.5);
  await expect.poll(async () => Number(await probe.docGet(mixerPath(RAINBOW, 'opacity')))).toBeLessThan(0.9);
  await page.getByRole('button', { name: 'Matrix sparkle blend mode: Screen' }).click();
  await page.getByRole('menuitemradio', { name: 'Multiply' }).click();
  await expect.poll(() => probe.docGet(mixerPath(SPARKLE, 'blend'))).toBe('Multiply');
  await page.getByRole('button', { name: 'Mute Matrix sparkle', exact: true }).click();
  await expect.poll(() => probe.docGet(mixerPath(SPARKLE, 'mute'))).toBe(true);
  await palette(page, 'Undo');
  await expect.poll(() => probe.docGet(mixerPath(SPARKLE, 'mute'))).not.toBe(true);

  // Wait until the mirror has caught up with the engine, then compare the whole document.
  const engineSnap = await probe.snapshot();
  await expect.poll(async () => (await downloadSnapshot(page)).rev, { timeout: 15_000 }).toBe(engineSnap.rev);
  const mirror = await downloadSnapshot(page);
  const latest = await probe.snapshot();
  expect(mirror.file).toBe(`luxgraph-doc-rev${String(latest.rev)}.json`);
  expect(mirror.rev).toBe(latest.rev);
  expect(mirror.doc).toEqual(latest.doc);
});

test('exit 3: Show controls are live overrides — no undo entry, no document edit, the L badge releases them', async ({
  page,
  engine,
  probe,
}) => {
  await probe.watchLive();
  await openStudio(page, engine, 'show');
  await expect(page.getByTestId('show-mode')).toBeVisible();
  const history = await probe.historyLength();
  const master = await probe.docGet('/mixer/master/intensity');

  await dragFader(page, 'Master intensity', 0.5);
  await page
    .getByRole('group', { name: 'Tracks' })
    .getByRole('button', { name: 'Mute Rainbow chase', exact: true })
    .click();
  await expect.poll(() => probe.isLive(MASTER_LIVE), { message: 'the master is a live override' }).toBe(true);
  await expect.poll(() => probe.isLive(liveTrack(RAINBOW, 'mute'))).toBe(true);
  expect(await probe.historyLength(), 'Show makes no undo entries').toBe(history);
  expect(await probe.docGet('/mixer/master/intensity'), 'the document keeps its value').toEqual(master);
  expect(await probe.docGet(mixerPath(RAINBOW, 'mute'))).not.toBe(true);

  const badge = page.getByRole('button', { name: 'Live override on Master intensity, press to release' });
  await expect(badge).toBeVisible();
  await badge.click();
  await expect.poll(() => probe.isLive(MASTER_LIVE)).toBe(false);
  await expect(badge).toHaveCount(0);
  expect(await probe.historyLength()).toBe(history);
});

test('exit 4: a socket dropped mid-gesture — the edit reverts after the grace, a Show override holds', async ({
  browser,
  engine,
  probe,
}) => {
  test.setTimeout(120_000);
  await probe.watchLive();
  const { page, net } = await proxiedStudio(browser, engine, 'perform');
  const fader = 'Rainbow chase opacity';
  await dragFader(page, fader, 0.5, false);
  await expect.poll(() => probe.isLive(liveTrack(RAINBOW, 'opacity'))).toBe(true);
  net.block(true);
  net.drop();
  await expect(reconnectBanner(page)).toBeVisible();
  await page.mouse.up();
  // The engine holds the override for its 2 s grace, then drops it without a commit.
  await expect.poll(() => probe.isLive(liveTrack(RAINBOW, 'opacity')), { timeout: 6_000 }).toBe(false);
  await page.waitForTimeout(1_000);
  expect(await probe.docGet(mixerPath(RAINBOW, 'opacity')), 'no document edit').toBe(1);
  net.block(false);
  await expect(reconnectBanner(page)).toHaveCount(0, { timeout: 20_000 });
  await expect.poll(() => sliderValue(page, fader)).toBeCloseTo(1, 3);

  // Show: the same drop keeps the live value (Show sends live.set only).
  await page.keyboard.press('Control+6');
  await expect(page.getByTestId('show-mode')).toBeVisible();
  await dragFader(page, 'Master intensity', 0.5, false);
  await expect.poll(() => probe.isLive(MASTER_LIVE)).toBe(true);
  net.block(true);
  net.drop();
  await expect(reconnectBanner(page)).toBeVisible();
  await page.mouse.up();
  await page.waitForTimeout(3_000);
  expect(probe.isLive(MASTER_LIVE), 'the Show override survives the drop').toBe(true);
  net.block(false);
  await expect(reconnectBanner(page)).toHaveCount(0, { timeout: 20_000 });
  await expect(page.getByRole('button', { name: 'Live override on Master intensity, press to release' })).toBeVisible();
  await page.context().close();
  await net.close();
});

test.describe('exit 5 (keep window 4 s)', () => {
  test.use({ engineOptions: { sessionKeepS: 4 } });

  test('a short drop resumes and catches up; a drop past the keep window re-synchronizes', async ({
    browser,
    engine,
    probe,
  }) => {
    test.setTimeout(120_000);
    const { page, net } = await proxiedStudio(browser, engine, 'perform');

    // (a) Offline 1 s while another client edits: resumed, the edit is caught up.
    net.block(true);
    net.drop();
    const history = await probe.historyLength();
    const edit = [{ kind: 'set', args: { path: mixerPath(SPARKLE, 'opacity'), value: 0.5 } }];
    const first = await probe.apply(edit);
    // A retransmission of the same seq is answered, not applied again (01 §10.9).
    const again = await probe.apply(edit, first.seq);
    expect(again.result).toEqual(first.result);
    expect(await probe.historyLength(), 'one undo entry for one seq').toBe(history + 1);
    await page.waitForTimeout(1_000);
    net.block(false);
    await expect(reconnectBanner(page)).toHaveCount(0, { timeout: 20_000 });
    await expect.poll(() => lastReconnect(page)).toMatch(/^Session resumed at .*caught up/);
    await expect.poll(() => sliderValue(page, 'Matrix sparkle opacity')).toBeCloseTo(0.5, 3);

    // (c) Offline 6 s (past the 4 s window): re-synchronized from a fresh snapshot.
    net.block(true);
    net.drop();
    await page.waitForTimeout(6_000);
    net.block(false);
    await expect(reconnectBanner(page)).toHaveCount(0, { timeout: 30_000 });
    await expect
      .poll(() => lastReconnect(page))
      .toMatch(/^Document reloaded at .*\(the engine no longer kept the session\); no edits were lost\./);
    await page.context().close();
    await net.close();
  });
});

test('exit 6: a preempted fader names the client that took it', async ({ page, engine, probe, browser }) => {
  await openStudio(page, engine, 'perform');
  const editor = await editorPage(browser, engine, probe, 'perform');
  await expect(editor.getByTestId('perform-mode')).toBeVisible();
  await dragFader(page, 'Master intensity', 0.2, false);
  // The editor grabs the same fader: its gesture.begin preempts ours, and ours names the holder
  // for 2 s (07 §4.7), so look while the editor's drag has only just started.
  const box = await editor.getByRole('slider', { name: 'Master intensity' }).boundingBox();
  if (box === null) throw new Error('the editor’s master fader has no layout box');
  await editor.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await editor.mouse.down();
  await editor.mouse.move(box.x + box.width / 2, box.y + box.height * 0.7);
  await expect(page.getByText('Held by FOH editor')).toBeVisible();
  await editor.mouse.up();
  await page.mouse.up();
  await editor.context().close();
});

test('W7: Perform strip meters report the engine’s real levels', async ({ page, engine, probe }) => {
  expect(probe.serverFeatures, 'the engine serves meters (meters.v1)').toContain('meters.v1');
  await openStudio(page, engine, 'perform');
  const perform = page.getByTestId('perform-mode');
  await expect(perform.getByText('not served')).toHaveCount(0);
  await expect(perform.getByText('live', { exact: true })).toBeVisible();
  await expect
    .poll(async () => Number((await perform.locator('[data-level]').first().getAttribute('data-level')) ?? '0'), {
      message: 'a strip meter shows a level',
      timeout: 15_000,
    })
    .toBeGreaterThan(0);
});
