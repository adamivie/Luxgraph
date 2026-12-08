import AxeBuilder from '@axe-core/playwright';
import { expect, type Page, test as base } from '@playwright/test';

import { type MockEngineServer, startMockEngineServer } from '../e2e/fixtures/mockEngineServer';

/**
 * Output / patching goldens (09 §C, 07 §12, docs/dev/M1c-frontend.md §7):
 * the Output screen (VD-9), the devices panel, port strips with an overflow
 * segment, the universe map with a conflict, guardrails, the colour-order
 * wizard steps and the installer sheet (screen and print). The stage below
 * is built so every state shows: a pinned run overlapping an auto run
 * (S0806), a port over capacity (S0809), an RGBW port and a DDP controller.
 *
 * Owner: patch agent.
 */

const run = (prop: string, string = 0, start?: unknown): unknown => ({
  String: { emitter: { Prop: prop }, string, nodes: null, mirror: false, ...(start === undefined ? {} : { start }) },
});

const line = (id: string, name: string, nodes: number, strings = 1): unknown => ({
  id,
  name,
  model: { type: 'Line', nodes, strings, length_m: nodes / 30, spacing: 'Centers' },
  transform: { translation: [0, 1, 0], rotation: [0, 0, 0, 1], scale: [1, 1, 1] },
});

const STAGE = {
  props: {
    roof: line('roof', 'Roofline', 300),
    arch: line('arch', 'Arches', 200, 2),
    tree: line('tree', 'Mega tree', 160),
    win: line('win', 'Windows', 90),
  },
  emitter_order: [{ Prop: 'roof' }, { Prop: 'arch' }, { Prop: 'tree' }, { Prop: 'win' }],
  controllers: {
    f16: {
      id: 'f16',
      name: 'Falcon F16',
      enabled: true,
      transport: { Udp: { ip: '10.0.0.40', port: 6454 } },
      output: { protocol: { type: 'ArtNet', sync: true }, brightness: 1 },
      ports: [
        {
          index: 0,
          ic: 'ws2811',
          max_pixels: 1024,
          null_pixels_start: 1,
          output: { max_current_a: 5 },
          runs: [run('roof'), run('arch', 0, { kind: 'pin', universe: 1, channel: 1 })],
        },
        { index: 1, ic: 'sk6812_rgbw', max_pixels: 120, runs: [run('tree')] },
        { index: 2, ic: 'ws2812b', max_pixels: 400, runs: [run('arch', 1)] },
      ],
    },
    eaves: {
      id: 'eaves',
      name: 'Eaves sACN',
      enabled: true,
      transport: { Udp: { ip: '10.0.0.41', port: 5568 } },
      output: { protocol: { type: 'Sacn' }, brightness: 1 },
      ports: [{ index: 0, ic: 'ws2811', max_pixels: 680, runs: [] }],
    },
    ddp: {
      id: 'ddp',
      name: 'Matrix DDP',
      enabled: false,
      transport: { Udp: { ip: '10.0.0.42', port: 4048 } },
      output: { protocol: { type: 'Ddp' }, brightness: 1 },
      ports: [{ index: 0, ic: 'ws2812b', addressing: 'PortNative', runs: [] }],
    },
  },
  controller_order: ['f16', 'eaves', 'ddp'],
};

const test = base.extend<{ engine: MockEngineServer }>({
  // eslint-disable-next-line no-empty-pattern -- Playwright fixtures take their dependencies as a destructured object.
  engine: async ({}, use) => {
    const server = await startMockEngineServer({ stage: STAGE });
    server.m1a.engine.setDevices({
      devices: [
        { device: 'f16', state: 'SendOnly', reasons: [], fps: 40 },
        { device: 'eaves', state: 'Degraded', reasons: ['Overrun'], fps: 31 },
        { device: 'ddp', state: 'Disabled', reasons: [] },
      ],
    });
    await use(server);
    await server.close();
  },
});

async function openOutput(page: Page, engine: MockEngineServer): Promise<void> {
  await page.goto('/output');
  await page.getByRole('textbox', { name: 'Engine address' }).fill(engine.url);
  await page.getByRole('button', { name: 'Connect' }).click();
  await page.getByLabel('Or an access token').fill('test-token');
  await page.getByRole('button', { name: 'Use token' }).click();
  await expect(page.getByRole('table', { name: 'Controllers' })).toBeVisible();
  await expect(page.getByRole('button', { name: /^Roofline · string 1: run 1, 300 pixels, U\d+\.\d+–/ })).toBeVisible();
  await page.evaluate(async () => {
    await document.fonts.ready;
  });
  await page.waitForTimeout(200);
}

const masks = (page: Page) => [page.getByRole('status', { name: 'Engine status' }), page.getByTitle('Engine endpoint')];

async function shot(page: Page, name: string): Promise<void> {
  await page.mouse.move(1, 1);
  await expect(page).toHaveScreenshot(name, { mask: masks(page) });
}

test('VD-9 output screen: devices, port strips with overflow, guardrail count', async ({ page, engine }) => {
  await openOutput(page, engine);
  await expect(page.getByRole('tab', { name: /^Guardrails \(\d+\)/ })).toBeVisible();
  await shot(page, 'output-screen.png');
  await expect(page.getByRole('region', { name: 'Devices' })).toHaveScreenshot('output-devices.png');
  await expect(page.getByRole('region', { name: 'Falcon F16 patch' })).toHaveScreenshot('output-port-strips.png');
});

test('universe map with an overlap', async ({ page, engine }) => {
  await openOutput(page, engine);
  await page.getByRole('tab', { name: 'Universes' }).click();
  await expect(page.getByRole('button', { name: /overlaps another run/ }).first()).toBeVisible();
  await page.mouse.move(1, 1);
  await expect(page.getByRole('region', { name: 'Falcon F16 patch' })).toHaveScreenshot('output-universe-map.png');
});

test('guardrails with their one-click fixes', async ({ page, engine }) => {
  await openOutput(page, engine);
  await page.getByRole('tab', { name: /^Guardrails/ }).click();
  await expect(page.getByRole('list', { name: 'Guardrails' })).toBeVisible();
  await page.mouse.move(1, 1);
  await expect(page.getByRole('region', { name: 'Falcon F16 patch' })).toHaveScreenshot('output-guardrails.png');
});

test('port inspector and the colour-order wizard steps', async ({ page, engine }) => {
  await openOutput(page, engine);
  await page.getByRole('button', { name: /^Port 2 1 run/ }).click();
  await expect(page.getByRole('heading', { name: 'Falcon F16 · Port 2' })).toBeVisible();
  await shot(page, 'output-port-inspector.png');
  await page.getByRole('button', { name: 'Wizard…' }).click();
  const dialog = page.getByRole('dialog');
  await page.mouse.move(1, 1);
  await expect(dialog).toHaveScreenshot('output-wizard-intro.png');
  await dialog.getByRole('button', { name: 'Start' }).click();
  await dialog.getByRole('button', { name: 'Green' }).click();
  await page.mouse.move(1, 1);
  await expect(dialog).toHaveScreenshot('output-wizard-asking.png');
  for (const c of ['Red', 'Blue', 'White']) await dialog.getByRole('button', { name: c }).click();
  await page.mouse.move(1, 1);
  await expect(dialog).toHaveScreenshot('output-wizard-ready.png');
  await dialog.getByRole('button', { name: 'Restart' }).click();
  for (const c of ['Red', 'Red', 'Blue', 'White']) await dialog.getByRole('button', { name: c }).click();
  await page.mouse.move(1, 1);
  await expect(dialog).toHaveScreenshot('output-wizard-invalid.png');
});

test('installer sheet on screen and in print', async ({ page, engine }) => {
  await openOutput(page, engine);
  await page.getByRole('tab', { name: 'Installer sheet' }).click();
  await expect(page.getByRole('table', { name: 'Falcon F16 runs' })).toBeVisible();
  await page.mouse.move(1, 1);
  await expect(page.getByRole('region', { name: 'Falcon F16 patch' })).toHaveScreenshot('output-installer.png');
  await page.evaluate(() => {
    document.body.dataset['luxPrint'] = 'installer';
  });
  await page.emulateMedia({ media: 'print' });
  await expect(page).toHaveScreenshot('output-installer-print.png', { fullPage: true });
});

test('output screen has no axe violations', async ({ page, engine }) => {
  await openOutput(page, engine);
  await page.getByRole('button', { name: /^Port 1 / }).click();
  const results = await new AxeBuilder({ page }).include('main').analyze();
  const found = results.violations.flatMap((v) =>
    v.nodes.map((n) => `${v.id}: ${n.target.join(' ')} ${n.html.slice(0, 120)}`),
  );
  expect(found).toEqual([]);
});

test('Add controller sheet: empty, filled, invalid address; Add like this pre-filled', async ({ page, engine }) => {
  await openOutput(page, engine);
  await page.getByRole('button', { name: 'Add controller…' }).click();
  const sheet = page.getByRole('dialog', { name: 'Add controller' });
  await expect(sheet.getByRole('textbox', { name: 'Name' })).toBeFocused();
  await page.mouse.move(1, 1);
  await expect(sheet).toHaveScreenshot('output-add-controller-empty.png');

  await sheet.getByRole('textbox', { name: 'Name' }).fill('Roofline 2');
  await sheet.getByRole('radio', { name: 'sACN' }).click();
  await sheet.getByRole('textbox', { name: 'Address' }).fill('10.0.0.43');
  await sheet.getByRole('textbox', { name: 'Ports' }).fill('4');
  await sheet.getByRole('textbox', { name: 'Universes per port' }).fill('4');
  await sheet.getByRole('textbox', { name: 'First universe' }).fill('20');
  await sheet.getByLabel('Pixel IC').selectOption('ws2812b');
  await sheet.getByLabel('Colour order').selectOption('GRB');
  await sheet.getByRole('textbox', { name: 'Name' }).focus();
  await expect(sheet.getByTestId('add-controller-summary')).toHaveText('4 ports · universes 20–35 · from channel 1');
  await expect(sheet).toHaveScreenshot('output-add-controller-filled.png');

  await sheet.getByRole('textbox', { name: 'Address' }).fill('roof-wled.local');
  await sheet.getByRole('button', { name: 'Add controller' }).click();
  await expect(
    sheet.getByText('Use the controller’s IP address; the engine does not look up host names.'),
  ).toBeVisible();
  await page.mouse.move(1, 1);
  await expect(sheet).toHaveScreenshot('output-add-controller-invalid.png');
  const results = await new AxeBuilder({ page }).include('[role="dialog"]').analyze();
  expect(results.violations.map((v) => v.id)).toEqual([]);
  await sheet.getByRole('button', { name: 'Cancel' }).click();
  await expect(sheet).toBeHidden();

  await page.getByRole('button', { name: 'Add a controller like Falcon F16' }).click();
  const adopt = page.getByRole('dialog', { name: 'Add a controller like Falcon F16' });
  await expect(adopt.getByRole('textbox', { name: 'Address' })).toBeFocused();
  await page.mouse.move(1, 1);
  await expect(adopt).toHaveScreenshot('output-add-controller-adopt.png');
});
