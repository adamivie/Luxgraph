import { expect, type Page, test as base } from '@playwright/test';

import { type MockEngineServer, startMockEngineServer } from './fixtures/mockEngineServer';

const test = base.extend<{ engine: MockEngineServer }>({
  // eslint-disable-next-line no-empty-pattern -- Playwright fixtures take their dependencies as a destructured object.
  engine: async ({}, use) => {
    const server = await startMockEngineServer();
    await use(server);
    await server.close();
  },
});

/** Console errors and uncaught page errors fail the test. */
function trackErrors(page: Page): string[] {
  const errors: string[] = [];
  page.on('pageerror', (err) => errors.push(`pageerror: ${err.message}`));
  page.on('console', (msg) => {
    if (msg.type() === 'error') errors.push(`console: ${msg.text()}`);
  });
  return errors;
}

async function connect(page: Page, engine: MockEngineServer): Promise<void> {
  await page.goto('/');
  await expect(page).toHaveURL(/\/stage$/);
  await expect(page.getByRole('heading', { name: 'Connect to an engine' })).toBeVisible();
  await page.getByRole('textbox', { name: 'Engine address' }).fill(engine.url);
  await page.getByRole('button', { name: 'Connect' }).click();
  // Not paired yet: the engine asks for credentials.
  await expect(page.getByText('This browser is not paired with the engine yet', { exact: false })).toBeVisible();
  await page.getByLabel('Or an access token').fill('test-token');
  await page.getByRole('button', { name: 'Use token' }).click();
  await expect(page.getByRole('heading', { name: 'Stage' })).toBeVisible();
  await expect(page.getByRole('status', { name: 'Engine status' })).toContainText('Engine');
}

test('connects to the engine, switches modes and shows the live document', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await connect(page, engine);
  await expect(page.getByRole('button', { name: /^Project: Demo Show/ })).toBeVisible();

  const modes = page.getByRole('tablist', { name: 'Workspace modes' });
  await modes.getByRole('tab', { name: 'Perform' }).click();
  await expect(page).toHaveURL(/\/perform$/);
  await expect(modes.getByRole('tab', { name: 'Perform' })).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByRole('group', { name: 'Mixer' }).getByRole('region')).toHaveCount(4);

  await page.keyboard.press('Control+5');
  await expect(page).toHaveURL(/\/output$/);
  const table = page.getByRole('table', { name: 'Controllers' });
  await expect(table.getByRole('row', { name: /Stage left/ })).toContainText('Online');
  await expect(table.getByRole('row', { name: /Backdrop/ })).toContainText('Disabled');

  // Deep links and reloads keep the mode; the engine address is remembered.
  await page.reload();
  await expect(page).toHaveURL(/\/output$/);
  await expect(page.getByRole('table', { name: 'Controllers' })).toBeVisible();
  expect(errors).toEqual([]);
});

test('moving a fader streams live.set and commits the value; undo via the palette reverts it', async ({
  page,
  engine,
}) => {
  const errors = trackErrors(page);
  await connect(page, engine);
  await page.keyboard.press('Control+3');
  const fader = page.getByRole('slider', { name: 'Wash opacity' });
  await expect.poll(async () => Number(await fader.getAttribute('aria-valuenow'))).toBeCloseTo(0.8, 5);

  const box = await fader.boundingBox();
  if (box === null) throw new Error('fader has no box');
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.down();
  for (let i = 1; i <= 8; i++) await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2 + i * 6);
  await expect
    .poll(() => engine.m1a.engine.allReceived('live.set').length, { message: 'live.set sent during the drag' })
    .toBeGreaterThan(0);
  await page.mouse.up();

  const sent = engine.m1a.engine.allReceived('live.set').map((m) => JSON.stringify(m.params));
  expect(sent.some((p) => p.includes('/tracks/t1/mixer/opacity'))).toBe(true);
  await expect.poll(() => engine.m1a.engine.getAt('/mixer/tracks/t1/mixer/opacity')).toBeLessThan(0.8);
  const committed = Number(engine.m1a.engine.getAt('/mixer/tracks/t1/mixer/opacity'));
  // The engine's values stream is f32: the fader shows the committed value at that precision.
  await expect.poll(async () => Number(await fader.getAttribute('aria-valuenow'))).toBeCloseTo(committed, 5);

  // Undo through the command palette.
  await page.keyboard.press('Control+k');
  const palette = page.getByRole('combobox');
  await expect(palette).toBeFocused();
  await palette.fill('undo');
  await expect(page.getByRole('option').first()).toContainText('Undo');
  // Wait until it is available, as a user would: it can be briefly off while the engine catches up.
  await expect(
    page.getByRole('dialog', { name: 'Search palette' }).getByRole('option', { selected: true }),
  ).not.toHaveAttribute('aria-disabled', 'true');
  await page.keyboard.press('Enter');
  await expect.poll(() => engine.m1a.engine.getAt('/mixer/tracks/t1/mixer/opacity')).toBe(0.8);
  await expect.poll(async () => Number(await fader.getAttribute('aria-valuenow'))).toBeCloseTo(0.8, 5);
  expect(engine.m1a.engine.allReceived('undo')).toHaveLength(1);
  expect(errors).toEqual([]);
});

test('shows the reconnect banner while the engine is unreachable and recovers', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await connect(page, engine);
  await page.keyboard.press('Control+3');
  await expect(page.getByRole('group', { name: 'Mixer' })).toBeVisible();

  engine.m1a.engine.refuseConnections = true;
  engine.m1a.engine.dropAll();
  const banner = page.getByRole('status').filter({ hasText: 'Reconnecting to the engine' });
  await expect(banner).toBeVisible();
  await expect(banner).toContainText('the show is unaffected');
  // The workspace stays on screen while reconnecting.
  await expect(page.getByRole('group', { name: 'Mixer' })).toBeVisible();

  await expect(banner.getByRole('button', { name: 'Retry now' })).toBeVisible();

  // The engine comes back: the client's backoff (≤ 5 s) reconnects and resumes the session.
  engine.m1a.engine.refuseConnections = false;
  await expect(banner).toBeHidden({ timeout: 15_000 });
  await expect(page.getByRole('slider', { name: 'Wash opacity' })).toBeVisible();
  expect(errors).toEqual([]);
});

test('the first visit asks to name this Studio; the name reaches the engine and sticks', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await page.goto('/');
  const prompt = page.getByRole('form', { name: 'Name this Studio' });
  await expect(prompt).toBeVisible();
  // Pre-filled with the browser and OS, never a cryptic id.
  await expect(prompt.getByRole('textbox', { name: 'Your name' })).toHaveValue(/^Chrome on (Linux|macOS|Windows)$/);
  await prompt.getByRole('textbox', { name: 'Your name' }).fill('FOH desk');
  await prompt.getByRole('button', { name: 'Use this name' }).click();
  await expect(page.getByRole('form', { name: 'Name this Studio' })).toHaveCount(0);
  await expect(page.getByRole('textbox', { name: 'Your name' })).toHaveValue('FOH desk');

  await page.getByRole('textbox', { name: 'Engine address' }).fill(engine.url);
  await page.getByRole('button', { name: 'Connect' }).click();
  await page.getByLabel('Or an access token').fill('test-token');
  await page.getByRole('button', { name: 'Use token' }).click();
  await expect(page.getByRole('heading', { name: 'Stage' })).toBeVisible();
  await expect
    .poll(() =>
      engine.m1a.engine
        .allReceived('session.set')
        .map((m) =>
          typeof m.params === 'object' && m.params !== null ? (Reflect.get(m.params, 'name') as unknown) : undefined,
        ),
    )
    .toContain('FOH desk');

  // Answered once: a later visit does not ask again.
  await page.reload();
  await expect(
    page.getByRole('group', { name: 'Mixer' }).or(page.getByRole('heading', { name: 'Stage' })),
  ).toBeVisible();
  await page.getByRole('button', { name: /^Project: / }).click();
  await page.getByRole('menuitem', { name: 'Engine connection…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Engine connection' });
  await expect(dialog.getByRole('textbox', { name: 'Your name' })).toHaveValue('FOH desk');
  await expect(dialog.getByRole('button', { name: 'Not now' })).toHaveCount(0);
  expect(errors).toEqual([]);
});

test('the top bar degrades by priority at narrow widths: nothing clipped, safety always on screen (C1 §6.4)', async ({
  page,
  engine,
  browser,
}) => {
  const errors = trackErrors(page);
  await connect(page, engine);
  // A second client: the presence stack is in the bar too (the walkthrough's overflow trigger).
  const other = await (await browser.newContext()).newPage();
  await connect(other, engine);
  await expect(page.getByRole('group', { name: /Also connected/ })).toBeVisible();
  const bar = page.locator('header').first();
  for (const width of [1440, 1280, 1024, 900, 800]) {
    await page.setViewportSize({ width, height: 800 });
    // Nothing overflows the bar or any of its groups (2 px: the hold button's ring). The bar
    // measures itself (useFitLevel), so the check runs once a frame has rendered at the new size.
    const overflow = () =>
      bar.evaluate(async (h) => {
        await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
        return [h, ...h.children]
          .filter((el) => el.scrollWidth > el.clientWidth + 2 && getComputedStyle(el).display !== 'none')
          .map(
            (el) =>
              `${el.tagName} ${el.getAttribute('aria-label') ?? ''} ${String(el.scrollWidth)}>${String(el.clientWidth)}`,
          );
      });
    expect(await overflow(), `at ${String(width)} px`).toEqual([]);
    // The safety cluster is fully on screen.
    for (const name of [/^(Arm|Disarm) outputs$/, /^BLACKOUT$/, /^Panic \(hold\)$/]) {
      const b = await page.getByRole('button', { name }).boundingBox();
      expect(b, `${String(name)} at ${String(width)} px`).not.toBeNull();
      expect((b?.x ?? 0) + (b?.width ?? 0), `${String(name)} at ${String(width)} px`).toBeLessThanOrEqual(width);
    }
    // The render rate is never cut: shown in full, or in the chip's tooltip once the bar hides it.
    const render = page.getByRole('status', { name: 'Engine status' }).locator('[title^="Render"]');
    await expect(render).toHaveAttribute('title', /Render \d+ Hz/);
  }
  // At 1440 everything is spelled out; at 900 the modes are one menu that still switches modes.
  await page.setViewportSize({ width: 1440, height: 800 });
  await expect(page.getByRole('status', { name: 'Engine status' })).toContainText(/Render\s*\d+ Hz/);
  await expect(page.getByRole('tab', { name: 'Perform' })).toBeVisible();
  await page.setViewportSize({ width: 900, height: 800 });
  await expect(page.getByRole('tab', { name: 'Perform' })).toBeHidden();
  await page.getByRole('button', { name: 'Workspace mode: Stage' }).click();
  await page.getByRole('menuitemradio', { name: /Perform/ }).click();
  await expect(page).toHaveURL(/\/perform$/);
  await expect(page.getByRole('button', { name: 'Workspace mode: Perform' })).toBeVisible();
  await other.context().close();
  expect(errors).toEqual([]);
});

test('the safety cluster is anchored: no RTT and no fit level moves PANIC/BLACKOUT', async ({ page, engine }) => {
  await connect(page, engine);
  const bar = page.locator('header').first();
  const rtt = page.getByRole('status', { name: 'Engine status' }).locator('[title^="Engine "]');
  const panic = page.getByRole('button', { name: /^Panic \(hold\)$/ });
  const blackout = page.getByRole('button', { name: /^BLACKOUT$/ });
  /** Right edges' distance from the viewport's right edge, and the Engine chip's width. */
  const geometry = async (width: number) => {
    const p = await panic.boundingBox();
    const b = await blackout.boundingBox();
    return {
      panic: width - (p?.x ?? 0) - (p?.width ?? 0),
      blackout: width - (b?.x ?? 0) - (b?.width ?? 0),
      chip: (await rtt.boundingBox())?.width ?? -1,
    };
  };
  const settle = () => page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  // RTT 1 ms (the in-process mock), ~90 ms and ~950 ms (sys.ping replies held; a ping every 2 s).
  const rtts = [
    { delay: 0, title: /^Engine \d ms$/ },
    { delay: 90, title: /^Engine 9\d ms$/ },
    { delay: 940, title: /^Engine 9\d\d ms$/ },
  ];
  let anchor: { panic: number; blackout: number } | null = null;
  for (const width of [1440, 1280]) {
    await page.setViewportSize({ width, height: 900 });
    let seen: Awaited<ReturnType<typeof geometry>> | null = null;
    for (const { delay, title } of rtts) {
      engine.m1a.engine.pingDelayMs = delay;
      await expect(rtt).toHaveAttribute('title', title, { timeout: 10_000 });
      await settle();
      const g = await geometry(width);
      seen ??= g;
      // The same PANIC/BLACKOUT x at every RTT, and the same chip width while the chip stays
      // `ok` (at >= 100 ms it turns warn: another state glyph, the value still 5 characters).
      expect(g, `${String(width)} px, ${String(delay)} ms`).toEqual(delay < 100 ? seen : { ...seen, chip: g.chip });
    }
    anchor ??= { panic: seen?.panic ?? -1, blackout: seen?.blackout ?? -1 };
    expect({ panic: seen?.panic, blackout: seen?.blackout }, `${String(width)} px`).toEqual(anchor);
    engine.m1a.engine.pingDelayMs = 0;
    await expect(rtt).toHaveAttribute('title', /^Engine \d ms$/, { timeout: 10_000 });
  }
  // The RTT is shown (not folded into the tooltip) at 1440 px.
  await page.setViewportSize({ width: 1440, height: 900 });
  await settle();
  await expect(bar).toHaveAttribute('data-collapse', '');
  // Across every fit level the cluster keeps its distance from the right edge.
  const levels = new Set<string>();
  for (const width of [1440, 1200, 1100, 1000, 900, 800, 700]) {
    await page.setViewportSize({ width, height: 900 });
    await settle();
    levels.add((await bar.getAttribute('data-collapse')) ?? '');
    const g = await geometry(width);
    expect({ panic: g.panic, blackout: g.blackout }, `${String(width)} px`).toEqual(anchor);
  }
  expect(levels.size, `fit levels seen: ${[...levels].join(' | ')}`).toBeGreaterThan(2);
});
