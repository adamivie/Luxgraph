import { type Browser, expect, type Page, test as base } from '@playwright/test';

import { type MockEngineServer, startMockEngineServer } from './fixtures/mockEngineServer';

/**
 * Perform / Show exit tests (07 §27.6; docs/dev/M1c-frontend.md §9) against
 * the mock engine: 3 fader gesture = one undo entry, 4 socket killed
 * mid-gesture, 6 two clients edit the same mixer, 7 show lock across
 * clients, 12 blackout never sent while disconnected.
 *
 * Owner: design agent.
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

async function connect(page: Page, engine: MockEngineServer, path = '/perform'): Promise<void> {
  await page.goto('/');
  await page.getByRole('textbox', { name: 'Engine address' }).fill(engine.url);
  await page.getByRole('button', { name: 'Connect' }).click();
  await page.getByLabel('Or an access token').fill('test-token');
  await page.getByRole('button', { name: 'Use token' }).click();
  await expect(page.getByRole('heading', { name: 'Stage' })).toBeVisible();
  await page.goto(path);
}

async function secondClient(browser: Browser, engine: MockEngineServer, path = '/perform'): Promise<Page> {
  const ctx = await browser.newContext();
  const page = await ctx.newPage();
  await connect(page, engine, path);
  return page;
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

test('exit 3: a fader drag is one undo entry and undo restores the value', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await connect(page, engine);
  await expect(page.getByTestId('perform-mode')).toBeVisible();
  const before = engine.m1a.undoLabels().length;
  await drag(page, 'Beams opacity', 60);
  await expect.poll(() => Number(engine.m1a.engine.getAt('/mixer/tracks/t2/mixer/opacity'))).toBeLessThan(1);
  expect(engine.m1a.undoLabels().length - before).toBe(1);
  await page.keyboard.press('Control+k');
  await page.getByRole('combobox').fill('undo');
  await expect(page.getByRole('option').first()).toContainText('Undo');
  await page.keyboard.press('Enter');
  await expect.poll(() => engine.m1a.engine.getAt('/mixer/tracks/t2/mixer/opacity')).toBe(1);
  await expect(page.getByRole('slider', { name: 'Beams opacity' })).toHaveAttribute('aria-valuenow', '1');
  expect(errors).toEqual([]);
});

test('exit 4: killing the socket mid-gesture leaves no stuck override and resyncs', async ({ page, engine }) => {
  await connect(page, engine);
  await expect(page.getByTestId('perform-mode')).toBeVisible();
  await drag(page, 'Wash opacity', 60, false);
  await expect.poll(() => engine.m1a.engine.allReceived('live.set').length).toBeGreaterThan(0);
  engine.m1a.engine.dropAll();
  await page.mouse.up();
  const banner = page.getByRole('status').filter({ hasText: 'Reconnecting to the engine' });
  await expect(banner).toBeHidden({ timeout: 15_000 });
  // After the resync the fader shows the engine's value, whatever it is.
  const doc = Number(engine.m1a.engine.getAt('/mixer/tracks/t1/mixer/opacity'));
  await expect(page.getByRole('slider', { name: 'Wash opacity' })).toHaveAttribute('aria-valuenow', String(doc));
});

test('exit 6: two clients mix together and see each other immediately', async ({ page, engine, browser }) => {
  await connect(page, engine);
  const other = await secondClient(browser, engine);
  await other.getByRole('button', { name: 'Mute Strobe' }).click();
  await expect(page.getByRole('button', { name: 'Mute Strobe' })).toHaveAttribute('aria-pressed', 'true');
  await drag(page, 'Strobe opacity', 80);
  await expect
    .poll(async () => Number(await other.getByRole('slider', { name: 'Strobe opacity' }).getAttribute('aria-valuenow')))
    .toBeLessThan(1);
  // The later edit wins on both clients.
  await page.getByRole('button', { name: 'Mute Strobe' }).click();
  await expect(other.getByRole('button', { name: 'Mute Strobe' })).toHaveAttribute('aria-pressed', 'false');
  await other.context().close();
});

test('exit 7: the show lock refuses edits on every client until it is released', async ({ page, engine, browser }) => {
  await connect(page, engine, '/show');
  const operator = await secondClient(browser, engine, '/perform');
  await page.getByRole('button', { name: 'Lock show' }).click();
  await expect(page.getByText(/Show locked by/)).toBeVisible();

  await operator.keyboard.press('Control+6');
  await expect(operator.getByText(/Edits are refused until an admin unlocks the show/)).toBeVisible();
  await operator.getByRole('button', { name: 'Mute Wash' }).click();
  await expect(operator.getByText('Mute Wash: the show is locked.').first()).toBeVisible();
  expect(engine.m1a.engine.getAt('/mixer/tracks/t1/mixer/mute')).toBe(false);

  await page.getByRole('button', { name: 'Unlock show' }).click();
  await expect(operator.getByText(/Show locked by/)).toBeHidden();
  await operator.getByRole('button', { name: 'Mute Wash' }).click();
  await expect.poll(() => engine.m1a.engine.getAt('/mixer/tracks/t1/mixer/mute')).toBe(true);
  await operator.context().close();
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
