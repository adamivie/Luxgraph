import { type Page } from '@playwright/test';

import { LED_PNG_SIZE, LuxRecv } from './fixtures/luxRecv';
import {
  dragFaderToBottom,
  expect,
  masterFader,
  openStudio,
  palette,
  test,
  trackErrors,
  undoHistory,
} from './fixtures/test';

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

const ROOF_PORT = '/stage/controllers/01JFG000000000000000CT0001/ports/0';

/** Arms the outputs from the safety cluster and drags the master to zero: the show is black on the wire. */
async function armWithBlackShow(page: Page, recv: LuxRecv): Promise<void> {
  await page.getByRole('button', { name: 'Arm outputs' }).click();
  await expect
    .poll(() => recv.latest()?.sum ?? 0, { message: `lux-recv receives lit frames\n${recv.log()}`, timeout: 15_000 })
    .toBeGreaterThan(0);
  await dragFaderToBottom(page, masterFader(page));
  await expect.poll(() => recv.latest()?.sum, { message: 'black frames on the wire' }).toBe(0);
}

test('walk pixels lights one roofline node at a time on the wire (TestPattern::SingleNode)', async ({
  page,
  engine,
}) => {
  const errors = trackErrors(page);
  const recv = await LuxRecv.start(engine, LED_PNG_SIZE);
  try {
    await openStudio(page, engine, 'perform');
    await armWithBlackShow(page, recv);

    await page.keyboard.press('Control+5');
    await page.getByRole('button', { name: /^Port 1 1 run/ }).click();
    const walk = page.getByRole('group', { name: 'Walk pixels of Roofline' });
    await walk.getByRole('button', { name: 'Next pixel' }).click();
    await expect(walk.getByRole('spinbutton', { name: 'Walk node' })).toHaveValue('1');
    await expect(page.getByRole('button', { name: /Tests running/ })).toBeVisible();
    // One LED at full level: a few PNG pixels at the roofline's start, nothing else.
    await expect
      .poll(() => recv.latest()?.lit ?? 0, { message: `node 1 lights on the wire\n${recv.log()}` })
      .toBeGreaterThan(0);
    const first = recv.latest();
    expect(first?.lit ?? Infinity, 'a single node, not the show').toBeLessThan(LED_PNG_SIZE * LED_PNG_SIZE * 0.002);
    const firstX = first?.litX ?? NaN;

    // The last node lights at the other end of the roofline, alone.
    const node = walk.getByRole('spinbutton', { name: 'Walk node' });
    await node.fill('300');
    await expect
      .poll(() => Math.abs((recv.latest()?.litX ?? firstX) - firstX), { message: 'node 300 is at the other end' })
      .toBeGreaterThan(0.5);
    expect(recv.latest()?.lit ?? Infinity).toBeLessThan(LED_PNG_SIZE * LED_PNG_SIZE * 0.002);

    // Next wraps to node 1 again; Stop returns the wire to the (black) show.
    await walk.getByRole('button', { name: 'Next pixel' }).click();
    await expect(node).toHaveValue('1');
    await expect.poll(() => Math.abs((recv.latest()?.litX ?? NaN) - firstX)).toBeLessThan(0.05);
    await walk.getByRole('button', { name: 'Stop' }).click();
    await expect(page.getByRole('button', { name: /Tests running/ })).toHaveCount(0);
    await expect.poll(() => recv.latest()?.sum, { message: 'stopping the walk blacks the wire' }).toBe(0);
    expect(errors).toEqual([]);
  } finally {
    await recv.stop();
  }
});

test('port settings, the colour-order wizard and the universe map round trip with the engine', async ({
  page,
  engine,
  probe,
}) => {
  const errors = trackErrors(page);
  const recv = await LuxRecv.start(engine, LED_PNG_SIZE);
  try {
    await openStudio(page, engine, 'perform');
    await armWithBlackShow(page, recv);
    await page.keyboard.press('Control+5');
    await page.getByRole('button', { name: /^Port 1 1 run/ }).click();
    const inspector = page.getByRole('tabpanel', { name: 'Inspector' });
    await expect(inspector.getByRole('heading', { name: 'Roofline sACN · Port 1' })).toBeVisible();

    // A port field is an undoable document edit the engine applies.
    await inspector.getByRole('checkbox', { name: 'Reverse' }).check();
    await expect.poll(() => probe.docGet(`${ROOF_PORT}/reverse`)).toBe(true);
    // History: the master drag, then the port edit.
    await palette(page, 'Show History panel');
    await expect(undoHistory(page)).toHaveCount(2);
    await expect(undoHistory(page).filter({ hasText: 'Set reverse of Roofline sACN port 1' })).toHaveCount(1);
    await page.locator('body').click({ position: { x: 2, y: 2 } });
    await page.keyboard.press('Control+z');
    await expect.poll(() => probe.docGet(`${ROOF_PORT}/reverse`)).toBe(false);
    await expect(inspector.getByRole('checkbox', { name: 'Reverse' })).not.toBeChecked();

    // The wizard lights each wire byte on the real port (output.wire_byte) and applies the
    // answer with output.color_order.apply: one undo entry.
    await inspector.getByRole('button', { name: 'Wizard…' }).click();
    const dialog = page.getByRole('dialog', { name: /^Colour order/ });
    await dialog.getByRole('button', { name: 'Start' }).click();
    await expect
      .poll(() => recv.latest()?.sum ?? 0, { message: 'the first wire byte is lit at full level' })
      .toBeGreaterThan(0);
    for (const seen of ['Green', 'Red', 'Blue']) await dialog.getByRole('button', { name: seen }).click();
    await expect(dialog.getByLabel('Wire order G R B')).toBeVisible();
    await dialog.getByRole('button', { name: 'Apply GRB' }).click();
    await expect(dialog.getByRole('status')).toContainText('now sends G R B');
    await expect.poll(() => probe.docGet(`${ROOF_PORT}/color_order`)).toBe('Grb');
    await dialog.getByRole('button', { name: 'Done' }).click();
    await expect(page.getByRole('button', { name: /Tests running/ })).toHaveCount(0);
    await expect.poll(() => recv.latest()?.sum, { message: 'closing the wizard stops the byte test' }).toBe(0);
    await expect(inspector.getByRole('combobox', { name: 'Colour order' })).toHaveValue(/grb/i);
    // The wizard's apply replaced the undone port edit: the master drag and the colour order.
    await expect(undoHistory(page)).toHaveCount(2);
    await expect(undoHistory(page).filter({ hasText: /colou?r order/i })).toHaveCount(1);

    // Click-to-address on the universe map answers from the engine (patch.lookup).
    await page.getByRole('tab', { name: 'Universes' }).click();
    await page
      .getByRole('button', { name: /^U2 ch 1–/ })
      .first()
      .click();
    const readout = page.getByRole('region', { name: 'Address readout' });
    await expect(readout).toContainText('Roofline · pixel 171');
    await expect(readout).toContainText('wire order G R B');
    expect(errors).toEqual([]);
  } finally {
    await recv.stop();
  }
});

test('a port edit raises a guardrail from the engine’s patch check; undo clears it', async ({
  page,
  engine,
  probe,
}) => {
  const errors = trackErrors(page);
  await openStudio(page, engine, 'output');
  await page.getByRole('button', { name: /^Port 1 1 run/ }).click();
  const inspector = page.getByRole('tabpanel', { name: 'Inspector' });
  await expect(inspector.getByRole('heading', { name: 'Roofline sACN · Port 1' })).toBeVisible();
  await page.getByRole('tab', { name: 'Guardrails' }).click();
  const cards = page.getByRole('list', { name: 'Guardrails' });
  await expect(cards).toHaveCount(0);

  // 300 roofline pixels on a 310-pixel port: above the 90 % advance warning (09 C.5 S0809).
  const capacity = inspector.getByRole('textbox', { name: 'Capacity' });
  await capacity.fill('310');
  await capacity.press('Enter');
  await expect.poll(() => probe.docGet(`${ROOF_PORT}/max_pixels`)).toBe(310);
  await expect(cards).toContainText('S0809');
  // Port and run numbers read 1-based, as everywhere in the UI (lux-output messages, M1c A2 W9).
  await expect(cards).toContainText('controller "Roofline sACN" port 1 run 1 reaches node 300 of the port limit 310');
  // The inspector's capacity meter reads the new limit.
  await expect(inspector.getByText('300 / 310 pixels')).toBeVisible();

  // Undo: the engine drops the limit and the warning goes away.
  await page.locator('body').click({ position: { x: 2, y: 2 } });
  await page.keyboard.press('Control+z');
  await expect.poll(() => probe.docGet(`${ROOF_PORT}/max_pixels`)).toBeNull();
  await expect(cards).toHaveCount(0);
  expect(errors).toEqual([]);
});

test('an overlapping pinned run raises S0806 naming both runs 1-based; its fix clears it', async ({
  page,
  engine,
  probe,
}) => {
  const errors = trackErrors(page);
  await openStudio(page, engine, 'output');
  // A second run on Matrix top's port, pinned onto the first run's universe 10 channel 1.
  await probe.apply([
    {
      kind: 'stage',
      args: {
        op: 'patch_run',
        controller: '01JFG000000000000000CT0002',
        port: 0,
        index: 1,
        run: {
          String: {
            emitter: { Prop: '01JFG000000000000000PR0002' },
            string: 0,
            start: { kind: 'pin', universe: 10, channel: 1 },
          },
        },
      },
    },
  ]);
  await page.getByRole('tab', { name: 'Guardrails' }).click();
  const cards = page.getByRole('list', { name: 'Guardrails' });
  await expect(cards).toContainText('S0806');
  await expect(cards).toContainText(
    'controller "Matrix top Art-Net" port 1 run 2 overlaps controller "Matrix top Art-Net" port 1 run 1 in universe 10 channel 1; the later run is not output',
  );
  // "Set all to Auto" (the engine's fix) places the pinned run after the first one.
  await cards.getByRole('button', { name: /Auto/ }).first().click();
  await expect(cards).toHaveCount(0);
  expect(errors).toEqual([]);
});

test('unpatching a string and dragging it back onto its port round trips with the engine', async ({
  page,
  engine,
  probe,
}) => {
  const errors = trackErrors(page);
  await openStudio(page, engine, 'output');
  const port = page.getByRole('group', { name: 'Port 1 runs' }).first();
  const run = port.getByRole('button', { name: /^Roofline · string 1: run 1/ });
  await run.press('Delete');
  await expect.poll(async () => ((await probe.docGet(`${ROOF_PORT}/runs`)) as unknown[]).length).toBe(0);

  // The engine takes the dropped string in its stored form (an Auto start is omitted).
  const string = page
    .getByRole('list', { name: 'Unpatched strings' })
    .getByRole('button', { name: /^Roofline · string 1/ });
  await string.dragTo(port);
  await expect
    .poll(() => probe.docGet(`${ROOF_PORT}/runs`), { message: 'the engine patches the dropped string' })
    .toEqual([{ String: { emitter: { Prop: '01JFG000000000000000PR0001' }, string: 0, nodes: null, mirror: false } }]);
  await expect(run).toBeVisible();
  expect(errors).toEqual([]);
});

test('a controller added by address, and one like it, land in the engine’s document (M1c-C1 §3.10)', async ({
  page,
  engine,
  probe,
}) => {
  const errors = trackErrors(page);
  await openStudio(page, engine, 'output');
  const devices = page.getByRole('table', { name: 'Controllers' });
  const before = (await probe.docGet('/stage/controller_order')) as string[];

  await page.getByRole('button', { name: 'Add controller…' }).click();
  let sheet = page.getByRole('dialog', { name: 'Add controller' });
  await sheet.getByRole('textbox', { name: 'Name' }).fill('Garage Art-Net');
  await sheet.getByRole('textbox', { name: 'Address' }).fill('127.0.0.1:6455');
  await sheet.getByRole('textbox', { name: 'Ports' }).fill('2');
  await sheet.getByRole('textbox', { name: 'Universes per port' }).fill('2');
  await sheet.getByRole('textbox', { name: 'First universe' }).fill('10');
  await sheet.getByRole('button', { name: 'Add controller' }).click();
  await expect(sheet).toBeHidden();
  await expect(devices.getByRole('row').filter({ hasText: 'Garage Art-Net' })).toContainText('127.0.0.1:6455');

  // The engine kept the client ULID and stored the ports set_ports sent.
  await expect
    .poll(async () => ((await probe.docGet('/stage/controller_order')) as string[]).length)
    .toBe(before.length + 1);
  const order = (await probe.docGet('/stage/controller_order')) as string[];
  const id = order.at(-1) ?? '';
  expect(id).toMatch(/^[0-9A-HJKMNP-TV-Z]{26}$/);
  expect(await probe.docGet(`/stage/controllers/${id}/transport`)).toEqual({ Udp: { ip: '127.0.0.1', port: 6455 } });
  const ports = (await probe.docGet(`/stage/controllers/${id}/ports`)) as { addressing: unknown; ic: unknown }[];
  expect(ports.map((p) => [p.addressing, p.ic])).toEqual([
    [{ Absolute: { universe: 10, start_channel: 1 } }, 'ws2811'],
    [{ Absolute: { universe: 12, start_channel: 1 } }, 'ws2811'],
  ]);

  // Add like this… copies the protocol settings and ports of an existing controller.
  await devices.getByRole('button', { name: 'Add a controller like Garage Art-Net' }).click();
  sheet = page.getByRole('dialog', { name: 'Add a controller like Garage Art-Net' });
  await sheet.getByRole('textbox', { name: 'Address' }).fill('127.0.0.2');
  await sheet.getByRole('button', { name: 'Add controller' }).click();
  await expect(sheet).toBeHidden();
  await expect
    .poll(async () => ((await probe.docGet('/stage/controller_order')) as string[]).length)
    .toBe(before.length + 2);
  const copy = ((await probe.docGet('/stage/controller_order')) as string[]).at(-1) ?? '';
  expect(await probe.docGet(`/stage/controllers/${copy}/name`)).toBe('Garage Art-Net 2');
  expect(await probe.docGet(`/stage/controllers/${copy}/ports`)).toEqual(ports);
  expect(errors).toEqual([]);
});
