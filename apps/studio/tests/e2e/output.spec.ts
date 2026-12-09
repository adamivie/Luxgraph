/**
 * Output / patching scenarios (09 §C, 07 §12) against the mock engine: drag
 * to patch, click-to-address, find address + walk, the colour-order wizard,
 * start-address pinning and the installer CSV download, over the real
 * WebSocket protocol and the production build.
 *
 * Owner: patch agent.
 */

import { readFile } from 'node:fs/promises';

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

function trackErrors(page: Page): string[] {
  const errors: string[] = [];
  page.on('pageerror', (err) => errors.push(`pageerror: ${err.message}`));
  page.on('console', (msg) => {
    if (msg.type() === 'error') errors.push(`console: ${msg.text()}`);
  });
  return errors;
}

async function openOutput(page: Page, engine: MockEngineServer): Promise<void> {
  await page.goto('/output');
  await page.getByRole('textbox', { name: 'Engine address' }).fill(engine.url);
  await page.getByRole('button', { name: 'Connect' }).click();
  await page.getByLabel('Or an access token').fill('test-token');
  await page.getByRole('button', { name: 'Use token' }).click();
  await expect(page.getByRole('heading', { name: 'Output', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: /^Truss · string 1: run 1, 50 pixels, U1\.1–U1\.150/ })).toBeVisible();
}

function runs(engine: MockEngineServer, port: number): unknown[] {
  const v = engine.m1a.engine.getAt(`/stage/controllers/c1/ports/${String(port)}/runs`);
  return Array.isArray(v) ? (v as unknown[]) : [];
}

/** A power model on the demo stage: the Truss port (c1 port 1) on a zone of an enabled PSU. */
function addPower(engine: MockEngineServer): void {
  engine.m1a.engine.injectPatch([
    {
      op: 'add',
      path: '/stage/power',
      value: {
        psus: [{ id: 'psu1', name: 'Roof PSU', voltage_v: 5, rated_a: 10, derate: 0.8, enabled: true }],
        zones: [{ id: 'z1', name: 'Roof', psu: 'psu1', max_a: null }],
        global_cap_a: null,
        policy_default: 'Proportional',
        attack_ms: 0,
        release_ms: 500,
      },
    },
    { op: 'add', path: '/stage/controllers/c1/ports/0/output', value: { zone: 'z1' } },
  ]);
}

/** The roof PSU limits, then sustains it (`PowerLimiting{psu}` health issue). */
function limitPower(engine: MockEngineServer): void {
  engine.m1a.engine.setPowerMeters([{ psu: 'psu1', est_a: 12, out_a: 8, gain_min: 0.6, limiting: true, est_w: 60 }]);
  engine.m1a.engine.setStatus({ health_issues: [{ kind: 'power_limiting', psu: 'psu1', since_ms: 1 }] });
}

test('drags a string onto a port and moves a run between ports, one undo entry each', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await openOutput(page, engine);
  // Unpatch (Delete), then drag the string from "Unpatched strings" onto port 2.
  await page.getByRole('button', { name: /^Truss · string 1: run 1/ }).press('Delete');
  await expect.poll(() => runs(engine, 0).length).toBe(0);
  const str = page
    .getByRole('list', { name: 'Unpatched strings' })
    .getByRole('button', { name: /^Truss · string 1 50 px/ });
  await str.dragTo(page.getByRole('group', { name: 'Port 2 runs' }));
  await expect.poll(() => runs(engine, 1).length).toBe(1);
  await expect(
    page.getByRole('group', { name: 'Port 2 runs' }).getByRole('button', { name: /^Truss · string 1: run 1/ }),
  ).toBeVisible();

  // Drag the run back to port 1.
  await page
    .getByRole('group', { name: 'Port 2 runs' })
    .getByRole('button', { name: /^Truss · string 1: run 1/ })
    .dragTo(page.getByRole('group', { name: 'Port 1 runs' }));
  await expect.poll(() => runs(engine, 0).length).toBe(1);
  expect(runs(engine, 1)).toHaveLength(0);
  expect(engine.m1a.undoLabels().slice(-3)).toEqual([
    expect.stringMatching(/Unpatch/),
    expect.stringMatching(/Patch/),
    expect.stringMatching(/Move/),
  ]);
  expect(errors).toEqual([]);
});

test('click-to-address on the universe map and find address with walk', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await openOutput(page, engine);
  await page.getByRole('tab', { name: 'Universes' }).click();
  await page.getByRole('button', { name: 'U1 ch 1–150: Truss' }).click();
  const bar = page.getByRole('region', { name: 'Address readout' });
  await expect(bar).toContainText('Truss · pixel 1 of 50');
  await expect(bar).toContainText('Stage left · port 1 · U1 ch 1–3 · wire order R G B');

  const find = page.getByRole('textbox', { name: 'Find address' });
  await find.fill('U1.151');
  await find.press('Enter');
  await expect(bar).toContainText('Nothing is patched at this address');
  await find.fill('1.150');
  await find.press('Enter');
  await expect(bar).toContainText('Truss · pixel 50 · component B');
  // The found pixel is walked (single node at full level): the active-tests chip shows it.
  await expect(bar).toContainText('Walking');
  await expect(page.getByRole('button', { name: /Tests running/ })).toBeVisible();
  // Esc (outside text fields) stops every test.
  await find.blur();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('button', { name: /Tests running/ })).toHaveCount(0);
  expect(errors).toEqual([]);
});

test('colour-order wizard lights each byte and applies the answer', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await openOutput(page, engine);
  await page.getByRole('button', { name: /^Port 1 1 run/ }).click();
  await page.getByRole('button', { name: 'Wizard…' }).click();
  const dialog = page.getByRole('dialog');
  await dialog.getByRole('button', { name: 'Start' }).click();
  await expect(page.getByRole('button', { name: /Tests running/ })).toBeVisible();
  for (const c of ['Blue', 'Blue', 'Red']) await dialog.getByRole('button', { name: c }).click();
  await expect(dialog.getByRole('alert')).toContainText('You saw blue twice');
  await dialog.getByRole('button', { name: 'Restart' }).click();
  for (const c of ['Blue', 'Red', 'Green']) await dialog.getByRole('button', { name: c }).click();
  await dialog.getByRole('button', { name: 'Apply BRG' }).click();
  await expect(dialog.getByRole('status')).toContainText('Port 1 now sends B R G');
  await expect.poll(() => engine.m1a.engine.getAt('/stage/controllers/c1/ports/0/color_order')).toBe('Brg');
  await dialog.getByRole('button', { name: 'Done' }).click();
  await expect(page.getByRole('button', { name: /Tests running/ })).toHaveCount(0);
  expect(errors).toEqual([]);
});

test('pins a start address from the port inspector', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await openOutput(page, engine);
  await page.getByRole('button', { name: /^Port 1 1 run/ }).click();
  await page.getByRole('combobox', { name: 'Start address of run 1' }).selectOption('pin');
  const universe = page.getByRole('textbox', { name: 'Universe' });
  await universe.fill('7');
  await universe.press('Enter');
  await expect
    .poll(() => engine.m1a.engine.getAt('/stage/controllers/c1/ports/0/runs/0/String/start'))
    .toEqual({ kind: 'pin', universe: 7, channel: 1 });
  await expect(page.getByRole('button', { name: /^Truss · string 1: run 1, 50 pixels, U7\.1–U7\.150/ })).toBeVisible();
  expect(errors).toEqual([]);
});

test('downloads the installer sheet as CSV', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await openOutput(page, engine);
  await page.getByRole('tab', { name: 'Installer sheet' }).click();
  const [download] = await Promise.all([
    page.waitForEvent('download'),
    page.getByRole('button', { name: 'Download CSV for Stage left' }).click(),
  ]);
  expect(download.suggestedFilename()).toBe('Stage-left-installer.csv');
  const path = await download.path();
  const text = await readFile(path, 'utf8');
  const lines = text.split('\r\n');
  expect(lines[0]).toBe(
    '"Port","Run","Prop","String","Pixels","Start","End","IC","Colour order","Null pixels (start / end)","Notes"',
  );
  expect(lines[1]).toBe('"1","1","Truss","1","50","U1.1","U1.150","WS2811","R G B","0 / 0",""');
  expect(errors).toEqual([]);
});

test('adds a controller by address, then one like it (M1c-C1 §3.10)', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await openOutput(page, engine);
  const devices = page.getByRole('table', { name: 'Controllers' });

  await page.getByRole('button', { name: 'Add controller…' }).click();
  let sheet = page.getByRole('dialog', { name: 'Add controller' });
  await sheet.getByRole('textbox', { name: 'Name' }).fill('Roofline');
  await sheet.getByRole('radio', { name: 'sACN' }).click();
  await sheet.getByRole('textbox', { name: 'Address' }).fill('10.0.0.60:5569');
  await sheet.getByRole('textbox', { name: 'Ports' }).fill('2');
  await sheet.getByRole('textbox', { name: 'Universes per port' }).fill('3');
  const applied = engine.m1a.engine.allReceived('cmd.apply').length;
  await sheet.getByRole('button', { name: 'Add controller' }).click();
  await expect(sheet).toBeHidden();
  // One envelope: add_controller (client ULID) then set_ports.
  const sent = engine.m1a.engine.allReceived('cmd.apply').slice(applied);
  expect(sent).toHaveLength(1);
  const commands = (sent[0]?.params as { commands: { args: { op: string } }[] }).commands;
  expect(commands.map((c) => c.args.op)).toEqual(['add_controller', 'set_ports']);
  const row = devices.getByRole('row').filter({ hasText: 'Roofline' });
  await expect(row).toContainText('sACN');
  await expect(row).toContainText('10.0.0.60:5569');
  await expect(row).toContainText('No report');
  await expect(row.getByRole('button', { name: 'Select controller Roofline' })).toHaveAttribute('aria-pressed', 'true');

  // Add like this…: same protocol and ports, a new address.
  await devices.getByRole('button', { name: 'Add like this… (Roofline)' }).click();
  sheet = page.getByRole('dialog', { name: 'Add a controller like Roofline' });
  await expect(sheet.getByRole('textbox', { name: 'Name' })).toHaveValue('Roofline 2');
  await expect(sheet.getByRole('textbox', { name: 'Address' })).toBeFocused();
  await expect(sheet.getByRole('textbox', { name: 'Universes per port' })).toHaveValue('3');
  await sheet.getByRole('textbox', { name: 'Address' }).fill('10.0.0.61');
  await sheet.getByRole('button', { name: 'Add controller' }).click();
  await expect(sheet).toBeHidden();
  await expect(devices.getByRole('row').filter({ hasText: 'Roofline 2' })).toContainText('10.0.0.61');

  // Undo removes the copy only.
  await page.keyboard.press('Control+z');
  await expect(devices.getByRole('row').filter({ hasText: 'Roofline 2' })).toHaveCount(0);
  await expect(devices.getByRole('row').filter({ hasText: 'Roofline' })).toHaveCount(1);
  expect(errors).toEqual([]);
});

test('the power chip opens the power panel; sustained limiting turns it amber', async ({ page, engine }) => {
  const errors = trackErrors(page);
  await openOutput(page, engine);
  const bar = page.getByRole('status', { name: 'Engine status' });
  await expect(bar.getByRole('button', { name: /^Power/ })).toHaveCount(0);
  addPower(engine);
  // The mock draws half the rating at full master: 5 A of 8 A usable.
  const chip = bar.getByRole('button', { name: /^Power\s*63%/ });
  await expect(chip).toHaveAttribute('data-state', 'ok');
  await chip.click();
  const table = page.getByRole('table', { name: 'Power supplies' });
  await expect(table.getByRole('row', { name: /Roof PSU/ })).toContainText('5.0 A');
  limitPower(engine);
  await expect(bar.getByRole('button', { name: /^Power limiting/ })).toHaveAttribute('data-state', 'warn');
  await expect(table.getByRole('row', { name: /Roof PSU/ })).toContainText('Sustained limiting');
  await expect(table.getByRole('row', { name: /Roof PSU/ })).toContainText('12.0 → 8.0 A');
  expect(errors).toEqual([]);
});
