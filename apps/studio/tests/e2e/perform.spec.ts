import { type Browser, expect, type Page, test as base } from '@playwright/test';

import { type MockEngineServer, startMockEngineServer } from './fixtures/mockEngineServer';

/**
 * Perform / Show exit tests (07 §27.6; docs/dev/M1c-frontend.md §9,
 * docs/dev/M1c-A2.md §3) against the mock engine: 1 the mirror equals the
 * engine's document, 3 fader gesture = one undo entry and Show = zero undo
 * entries, 4 socket killed mid-gesture (edit reverts after the grace, Show
 * holds), 5 resume vs resync, 6 preemption names the holder, 7 show lock
 * across clients, 12 blackout never sent while disconnected.
 *
 * Owner: design agent (A2: studio owner).
 */

const test = base.extend<{ engine: MockEngineServer }>({
  // eslint-disable-next-line no-empty-pattern -- Playwright fixtures take their dependencies as a destructured object.
  engine: async ({}, use) => {
    const server = await startMockEngineServer();
    await use(server);
    await server.close();
  },
});

function trackErrors(page: Page): string[] {
  const errors: string[] = [];
  page.on('pageerror', (err) => errors.push(`pageerror: ${err.message}`));
  page.on('console', (msg) => {
    // A refused edit while the show is locked is an expected engine error reply.
    if (msg.type() === 'error' && !msg.text().includes('show lock')) errors.push(`console: ${msg.text()}`);
  });
  return errors;
}

async function connect(page: Page, engine: { readonly url: string }, path = '/perform'): Promise<void> {
  await page.goto('/');
  await page.getByRole('textbox', { name: 'Engine address' }).fill(engine.url);
  await page.getByRole('button', { name: 'Connect' }).click();
  await page.getByLabel('Or an access token').fill('test-token');
  await page.getByRole('button', { name: 'Use token' }).click();
  await expect(page.getByRole('heading', { name: 'Stage' })).toBeVisible();
  await page.goto(path);
}

async function secondClient(browser: Browser, engine: { readonly url: string }, path = '/perform'): Promise<Page> {
  const ctx = await browser.newContext();
  const page = await ctx.newPage();
  await connect(page, engine, path);
  return page;
}

/** Opens the engine connection dialog from the project menu. */
async function openConnection(page: Page): Promise<void> {
  await page.getByRole('button', { name: /^Project: / }).click();
  await page.getByRole('menuitem', { name: 'Engine connection…' }).click();
  await expect(page.getByRole('dialog', { name: 'Engine connection' })).toBeVisible();
}

async function closeDialog(page: Page): Promise<void> {
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog', { name: 'Engine connection' })).toBeHidden();
}

/** Sets "Your name" (07 §14.5) in the connection dialog. */
async function setDisplayName(page: Page, name: string): Promise<void> {
  await openConnection(page);
  const field = page.getByRole('textbox', { name: 'Your name' });
  await field.fill(name);
  await field.press('Enter');
  await closeDialog(page);
}

async function lastReconnect(page: Page): Promise<string> {
  await openConnection(page);
  const text = (await page.getByTestId('last-reconnect').textContent()) ?? '';
  await closeDialog(page);
  return text;
}

async function drag(page: Page, name: string, dy: number, release = true): Promise<void> {
  const fader = page.getByRole('slider', { name });
  const box = await fader.boundingBox();
  if (box === null) throw new Error(`${name} has no box`);
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  await page.mouse.move(x, y);
  await page.mouse.down();
  for (let i = 1; i <= 8; i += 1) await page.mouse.move(x, y + (dy * i) / 8);
  if (release) await page.mouse.up();
}

async function downloadSnapshot(
  page: Page,
): Promise<{ readonly file: string; readonly rev: number; readonly doc: unknown }> {
  await page.keyboard.press('Control+k');
  await page.getByRole('combobox').fill('Download document snapshot');
  await expect(page.getByRole('option').first()).toContainText('Download document snapshot');
  // Wait until it is available, as a user would: it can be briefly off while the engine catches up.
  await expect(
    page.getByRole('dialog', { name: 'Search palette' }).getByRole('option', { selected: true }),
  ).not.toHaveAttribute('aria-disabled', 'true');
  const download = page.waitForEvent('download');
  await page.keyboard.press('Enter');
  const file = await download;
  const { readFile } = await import('node:fs/promises');
  const snap = JSON.parse(await readFile(await file.path(), 'utf8')) as { rev: number; doc: unknown };
  return { file: file.suggestedFilename(), rev: snap.rev, doc: snap.doc };
}

test('exit 1: the downloaded snapshot equals the engine document', async ({ page, engine }) => {
  await connect(page, engine);
  await drag(page, 'Beams opacity', 40);
  await expect.poll(() => Number(engine.m1a.engine.getAt('/mixer/tracks/t2/mixer/opacity'))).toBeLessThan(1);
  // The mirror catches up with the engine's rev (patches apply once per frame).
  await expect.poll(async () => (await downloadSnapshot(page)).rev).toBe(engine.m1a.engine.rev);
  const snap = await downloadSnapshot(page);
  expect(snap.file).toBe(`luxgraph-doc-rev${String(engine.m1a.engine.rev)}.json`);
  expect(snap.doc).toEqual(engine.m1a.engine.getAt(''));
});

test('exit 3: a fader drag is one undo entry and undo restores the value', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await connect(page, engine);
  await expect(page.getByTestId('perform-mode')).toBeVisible();
  const before = engine.m1a.undoLabels().length;
  await drag(page, 'Beams opacity', 60);
  await expect.poll(() => Number(engine.m1a.engine.getAt('/mixer/tracks/t2/mixer/opacity'))).toBeLessThan(1);
  expect(engine.m1a.undoLabels().length - before).toBe(1);
  // The Studio has the commit (its fader shows the committed value) before undo is asked for.
  const committed = Number(engine.m1a.engine.getAt('/mixer/tracks/t2/mixer/opacity'));
  await expect
    .poll(async () => Number(await page.getByRole('slider', { name: 'Beams opacity' }).getAttribute('aria-valuenow')))
    .toBeCloseTo(committed, 5);
  await page.keyboard.press('Control+k');
  await page.getByRole('combobox').fill('undo');
  await expect(page.getByRole('option').first()).toContainText('Undo');
  // Wait until it is available, as a user would: it can be briefly off while the engine catches up.
  await expect(
    page.getByRole('dialog', { name: 'Search palette' }).getByRole('option', { selected: true }),
  ).not.toHaveAttribute('aria-disabled', 'true');
  await page.keyboard.press('Enter');
  await expect.poll(() => engine.m1a.engine.getAt('/mixer/tracks/t2/mixer/opacity')).toBe(1);
  await expect(page.getByRole('slider', { name: 'Beams opacity' })).toHaveAttribute('aria-valuenow', '1');
  expect(errors).toEqual([]);
});

test('exit 3 (show): Show controls make zero undo entries and carry the live badge', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await connect(page, engine, '/show');
  await expect(page.getByTestId('show-mode')).toBeVisible();
  const before = engine.m1a.undoLabels().length;
  const docBefore = engine.m1a.engine.getAt('/mixer/master/intensity');
  await drag(page, 'Master intensity', 80);
  await page.getByRole('button', { name: 'Mute Wash' }).click();
  await expect.poll(() => engine.m1a.engine.isLive('/master/intensity')).toBe(true);
  await expect.poll(() => engine.m1a.engine.liveValueOf('/tracks/t1/mixer/mute')).toBe(1);
  expect(engine.m1a.undoLabels().length).toBe(before);
  expect(engine.m1a.engine.getAt('/mixer/master/intensity')).toEqual(docBefore);
  expect(engine.m1a.engine.allReceived('cmd.apply')).toHaveLength(0);
  const badge = page.getByRole('button', { name: 'Live override on Master intensity, press to release' });
  await expect(badge).toBeVisible();
  await badge.click();
  await expect.poll(() => engine.m1a.engine.isLive('/master/intensity')).toBe(false);
  await expect(badge).toBeHidden();
  expect(errors).toEqual([]);
});

test('exit 4: killing the socket mid-gesture reverts after the grace and resyncs', async ({ page }) => {
  test.setTimeout(60_000);
  const engine = await startMockEngineServer({ gestureGraceMs: 2000 });
  try {
    await connect(page, engine);
    await expect(page.getByTestId('perform-mode')).toBeVisible();
    const doc = engine.m1a.engine.getAt('/mixer/tracks/t1/mixer/opacity');
    await drag(page, 'Wash opacity', 60, false);
    await expect.poll(() => engine.m1a.engine.isLive('/tracks/t1/mixer/opacity')).toBe(true);
    engine.m1a.engine.refuseConnections = true;
    engine.m1a.engine.dropAll();
    await page.mouse.up();
    // The engine holds the override for the 2 s grace, then drops it without a commit.
    expect(engine.m1a.engine.isLive('/tracks/t1/mixer/opacity')).toBe(true);
    await expect.poll(() => engine.m1a.engine.isLive('/tracks/t1/mixer/opacity'), { timeout: 5000 }).toBe(false);
    expect(engine.m1a.engine.getAt('/mixer/tracks/t1/mixer/opacity')).toEqual(doc);
    engine.m1a.engine.refuseConnections = false;
    const banner = page.getByRole('status').filter({ hasText: 'Reconnecting to the engine' });
    await expect(banner).toBeHidden({ timeout: 15_000 });
    // The values stream carries f32: compare as numbers.
    await expect
      .poll(async () => Number(await page.getByRole('slider', { name: 'Wash opacity' }).getAttribute('aria-valuenow')))
      .toBeCloseTo(Number(doc), 5);
  } finally {
    await engine.close();
  }
});

test('exit 4 (show): a Show drag survives the drop and keeps its badge', async ({ page }) => {
  test.setTimeout(60_000);
  const engine = await startMockEngineServer({ gestureGraceMs: 2000 });
  try {
    await connect(page, engine, '/show');
    await expect(page.getByTestId('show-mode')).toBeVisible();
    await drag(page, 'Master intensity', 80, false);
    await expect.poll(() => engine.m1a.engine.isLive('/master/intensity')).toBe(true);
    const live = engine.m1a.engine.liveValueOf('/master/intensity');
    engine.m1a.engine.refuseConnections = true;
    engine.m1a.engine.dropAll();
    await page.mouse.up();
    await page.waitForTimeout(3000);
    expect(engine.m1a.engine.isLive('/master/intensity')).toBe(true);
    expect(engine.m1a.engine.liveValueOf('/master/intensity')).toBe(live);
    engine.m1a.engine.refuseConnections = false;
    const banner = page.getByRole('status').filter({ hasText: 'Reconnecting to the engine' });
    await expect(banner).toBeHidden({ timeout: 15_000 });
    await expect(
      page.getByRole('button', { name: 'Live override on Master intensity, press to release' }),
    ).toBeVisible();
    await expect
      .poll(async () =>
        Number(await page.getByRole('slider', { name: 'Master intensity' }).getAttribute('aria-valuenow')),
      )
      .toBeCloseTo(Number(live), 5);
  } finally {
    await engine.close();
  }
});

test('exit 5: a short drop resumes; a drop past the keep window re-synchronizes', async ({ page }) => {
  test.setTimeout(60_000);
  const engine = await startMockEngineServer({ sessionRetentionMs: 4000 });
  try {
    await connect(page, engine);
    await expect(page.getByTestId('perform-mode')).toBeVisible();
    const banner = page.getByRole('status').filter({ hasText: 'Reconnecting to the engine' });

    engine.m1a.engine.dropAll();
    await expect(banner).toBeHidden({ timeout: 15_000 });
    await expect.poll(() => lastReconnect(page), { timeout: 10_000 }).toMatch(/^Session resumed at /);

    engine.m1a.engine.refuseConnections = true;
    engine.m1a.engine.dropAll();
    await page.waitForTimeout(6000);
    engine.m1a.engine.refuseConnections = false;
    await expect(banner).toBeHidden({ timeout: 20_000 });
    await expect
      .poll(() => lastReconnect(page), { timeout: 10_000 })
      .toMatch(/^Document reloaded at .*the engine no longer kept the session.*no edits were lost/);
  } finally {
    await engine.close();
  }
});

test('exit 6: two clients mix together; a taken fader names its holder', async ({ page, engine, browser }) => {
  await connect(page, engine);
  const other = await secondClient(browser, engine);
  await setDisplayName(other, 'FOH editor');
  await other.getByRole('button', { name: 'Mute Strobe' }).click();
  await expect(page.getByRole('button', { name: 'Mute Strobe' })).toHaveAttribute('aria-pressed', 'true');
  await page.getByRole('button', { name: 'Mute Strobe' }).click();
  await expect(other.getByRole('button', { name: 'Mute Strobe' })).toHaveAttribute('aria-pressed', 'false');

  // Preemption (07 §4.7): the later gesture takes the fader; the first client sees who holds it.
  await drag(page, 'Strobe opacity', 30, false);
  await expect.poll(() => engine.m1a.engine.isLive('/tracks/t3/mixer/opacity')).toBe(true);
  await drag(other, 'Strobe opacity', 90, false);
  await expect(page.getByText('Held by FOH editor')).toBeVisible();
  const held = engine.m1a.engine.liveValueOf('/tracks/t3/mixer/opacity');
  // The first client's further moves no longer reach the engine.
  const box = await page.getByRole('slider', { name: 'Strobe opacity' }).boundingBox();
  if (box === null) throw new Error('Strobe opacity has no box');
  await page.mouse.move(box.x + box.width / 2, box.y + 4);
  await page.mouse.up();
  await other.mouse.up();
  await expect.poll(() => Number(engine.m1a.engine.getAt('/mixer/tracks/t3/mixer/opacity'))).toBe(Number(held));
  await other.context().close();
});

test('exit 7: the show lock moves other clients to Show and refuses edits until it is released', async ({
  page,
  engine,
  browser,
}) => {
  await connect(page, engine, '/show');
  const operator = await secondClient(browser, engine, '/perform');
  // An edit before the lock gives the operator something to undo.
  await drag(operator, 'Beams opacity', 60);
  await expect.poll(() => Number(engine.m1a.engine.getAt('/mixer/tracks/t2/mixer/opacity'))).toBeLessThan(1);
  const value = engine.m1a.engine.getAt('/mixer/tracks/t2/mixer/opacity');

  await page.getByRole('button', { name: 'Lock show' }).click();
  await expect(page.getByText(/Show locked by/).first()).toBeVisible();

  // The operator lands in Show; edit modes are disabled with the reason.
  await expect(operator.getByTestId('show-mode')).toBeVisible();
  await expect(operator).toHaveURL(/\/show$/);
  const tabs = operator.getByRole('tablist', { name: 'Workspace modes' });
  const stageTab = tabs.getByRole('tab', { name: 'Stage' });
  await expect(stageTab).toHaveAttribute('aria-disabled', 'true');
  await expect(stageTab).toHaveAttribute('title', /^Show locked by /);
  await operator.keyboard.press('Control+1');
  await expect(operator.getByText(/Stage is not available: show locked by /)).toBeVisible();
  await expect(operator.getByTestId('show-mode')).toBeVisible();

  // Live control still works; a keyboard undo is sent and refused inline.
  await operator.getByRole('button', { name: 'Mute Wash' }).click();
  await expect.poll(() => engine.m1a.engine.liveValueOf('/tracks/t1/mixer/mute')).toBe(1);
  await operator.keyboard.press('Control+z');
  await expect(operator.getByText(/Undo refused: show locked by /)).toBeVisible();
  expect(engine.m1a.engine.getAt('/mixer/tracks/t2/mixer/opacity')).toEqual(value);

  await page.getByRole('button', { name: 'Unlock show' }).click();
  await expect(operator.getByText(/Show unlocked by /)).toBeVisible();
  await expect(operator.getByTestId('show-mode')).toBeVisible();
  await operator.getByRole('button', { name: 'Back to Perform' }).click();
  await expect(operator.getByTestId('perform-mode')).toBeVisible();
  await operator.keyboard.press('Control+z');
  await expect.poll(() => engine.m1a.engine.getAt('/mixer/tracks/t2/mixer/opacity')).toBe(1);
  await operator.context().close();
});

test('clips launch on press, open a live thumbnail and stop from the grid', async ({ page }) => {
  const engine = await startMockEngineServer({ clipSlots: true });
  try {
    const errors = trackErrors(page);
    await connect(page, engine);
    await page.getByRole('radio', { name: 'Clips' }).click();
    const grid = page.getByRole('table', { name: 'Clip grid' });
    await expect(grid).toBeVisible();
    await grid.getByRole('button', { name: /Drop/ }).click();
    await expect(grid.getByRole('button', { name: 'Stop Wash' })).toBeEnabled();
    await expect(grid.locator('button[data-state="playing"]')).toHaveCount(1);
    await expect(page.getByTestId('clip-thumb-t1')).toBeAttached();
    await expect
      .poll(() =>
        engine.m1a.engine
          .allReceived('stream.open')
          .map((m) => JSON.stringify(m.params))
          .some((p) => p.includes('"tap":"track"') && p.includes('"track_id":"t1"')),
      )
      .toBe(true);
    expect(engine.m1a.engine.allReceived('clip.launch').map((m) => m.params)).toContainEqual({ track: 't1', slot: 1 });
    await page.keyboard.press('Shift+Escape');
    await expect(grid.locator('button[data-state="playing"]')).toHaveCount(0);
    expect(engine.m1a.engine.allReceived('clip.stop').at(-1)?.params).toEqual({});
    expect(errors).toEqual([]);
  } finally {
    await engine.close();
  }
});

test('the clip thumbnail of a scoped track is framed on its lit pixels (C1)', async ({ page }) => {
  // Track t1 lights only "Window", 12 pixels at the stage's corner: the tile frames them.
  const engine = await startMockEngineServer({ clipSlots: true, scopedTrack: true });
  try {
    const errors = trackErrors(page);
    await connect(page, engine);
    await page.getByRole('radio', { name: 'Clips' }).click();
    const grid = page.getByRole('table', { name: 'Clip grid' });
    await grid.getByRole('button', { name: /Drop/ }).click();
    const thumb = page.getByTestId('clip-thumb-t1');
    await expect(thumb).toBeAttached();
    // The lit pixels' bounds across the tile, as fractions of its width: [left, right].
    const litBounds = (): Promise<readonly [number, number]> =>
      thumb.evaluate((el): [number, number] => {
        if (!(el instanceof HTMLCanvasElement)) return [0, 0];
        const ctx = el.getContext('2d');
        if (ctx === null) return [0, 0];
        const { data } = ctx.getImageData(0, 0, el.width, el.height);
        let lo = el.width;
        let hi = -1;
        for (let i = 0; i < data.length; i += 4) {
          if ((data[i] ?? 0) + (data[i + 1] ?? 0) + (data[i + 2] ?? 0) <= 60) continue;
          const x = (i / 4) % el.width;
          lo = Math.min(lo, x);
          hi = Math.max(hi, x);
        }
        return hi < lo ? [0, 0] : [lo / el.width, (hi + 1) / el.width];
      });
    // Unframed, the 0.3 m line sits at the tile's right edge (centre ≈ 0.94, span ≈ 0.11);
    // framed, it is centred and spans about a fifth of the tile.
    await expect
      .poll(
        async () => {
          const [lo, hi] = await litBounds();
          return hi - lo > 0.16 && Math.abs((lo + hi) / 2 - 0.5) < 0.1;
        },
        { message: 'the scoped track is framed in its tile', timeout: 10_000 },
      )
      .toBe(true);
    expect(errors).toEqual([]);
  } finally {
    await engine.close();
  }
});

test('a strobing clip leaves a lit poster, not its off phase (C1 §6.1)', async ({ page }) => {
  // t1's track tap is lit on its first frame only, then black (a strobe's off phase), so the live
  // canvas is dark when the 2 s poster mark comes: the poster keeps the lit frame.
  const engine = await startMockEngineServer({ clipSlots: true, trackStrobe: { period: 4, on: 1 } });
  try {
    const errors = trackErrors(page);
    await connect(page, engine);
    await page.getByRole('radio', { name: 'Clips' }).click();
    const grid = page.getByRole('table', { name: 'Clip grid' });
    await grid.getByRole('button', { name: /Drop/ }).click();
    await expect(page.getByTestId('clip-thumb-t1')).toBeAttached();
    const litSum = (id: string): Promise<number> =>
      page.getByTestId(id).evaluate((el) => {
        if (!(el instanceof HTMLCanvasElement)) return -1;
        const { data } = el.getContext('2d')?.getImageData(0, 0, el.width, el.height) ?? { data: [] };
        let sum = 0;
        for (let i = 0; i < data.length; i += 4) sum += (data[i] ?? 0) + (data[i + 1] ?? 0) + (data[i + 2] ?? 0);
        return sum;
      });
    // The live canvas ends dark (frames 1 and 2 are black).
    await expect.poll(() => litSum('clip-thumb-t1'), { message: 'the live tile shows the off phase' }).toBe(0);
    await page.waitForTimeout(2300);
    await page.keyboard.press('Shift+Escape');
    await expect(grid.locator('button[data-state="playing"]')).toHaveCount(0);
    const poster = page.getByTestId('clip-poster-t1-1');
    await expect(poster).toBeAttached();
    await expect.poll(() => litSum('clip-poster-t1-1'), { message: 'the poster is the lit frame' }).toBeGreaterThan(0);
    expect(errors).toEqual([]);
  } finally {
    await engine.close();
  }
});

test('the floating stage preview collapses with Alt+P per mode', async ({ page, engine }) => {
  await connect(page, engine);
  const pip = page.getByRole('region', { name: 'Stage preview' });
  await expect(pip).toBeVisible();
  await expect(pip.getByRole('button', { name: 'Hide preview' })).toHaveAttribute('aria-expanded', 'true');
  await page.keyboard.press('Alt+p');
  await expect(pip.getByRole('button', { name: 'Show preview' })).toHaveAttribute('aria-expanded', 'false');
  await page.keyboard.press('Control+6');
  await expect(page.getByTestId('show-mode')).toBeVisible();
  await expect(
    page.getByRole('region', { name: 'Stage preview' }).getByRole('button', { name: 'Hide preview' }),
  ).toBeVisible();
  // Never over the safety row.
  const pipBox = await page.getByRole('region', { name: 'Stage preview' }).boundingBox();
  const safety = await page.getByRole('group', { name: 'Show safety' }).boundingBox();
  if (pipBox === null || safety === null) throw new Error('no boxes');
  expect(pipBox.y + pipBox.height).toBeLessThanOrEqual(safety.y);
  // Back in Perform the preview is still collapsed (remembered per mode).
  await page.keyboard.press('Control+3');
  await expect(page.getByTestId('perform-mode')).toBeVisible();
  await expect(
    page.getByRole('region', { name: 'Stage preview' }).getByRole('button', { name: 'Show preview' }),
  ).toBeVisible();
});

test('exit 12: blackout is never sent while disconnected', async ({ page, engine }) => {
  await connect(page, engine, '/show');
  const blackout = page.getByRole('group', { name: 'Show safety' }).getByRole('button', { name: 'Blackout' });
  await expect(blackout).toBeVisible();
  engine.m1a.engine.refuseConnections = true;
  engine.m1a.engine.dropAll();
  await expect(blackout).toHaveAttribute('aria-disabled', 'true');
  await blackout.click({ force: true });
  await page.keyboard.press('Control+Shift+B');
  expect(engine.m1a.engine.allReceived('output.blackout')).toHaveLength(0);
  engine.m1a.engine.refuseConnections = false;
  await expect(blackout).not.toHaveAttribute('aria-disabled', 'true', { timeout: 15_000 });
});
