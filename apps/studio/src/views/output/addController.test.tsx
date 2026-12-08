import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { type Controller, type Json, readStage } from '@/model';

import { renderShell } from '../../../tests/unit/support/shellHarness';
import {
  addControllerEdit,
  blankDraft,
  type ControllerDraft,
  defaultOutput,
  draftLike,
  parseAddress,
  validateDraft,
  withProtocol,
} from './addController';

const ULID = '01J9Z8Y7X6W5V4T3S2R1Q0P9N8';

function draft(patch: Partial<ControllerDraft> = {}): ControllerDraft {
  return { ...blankDraft([]), address: '10.0.0.40', ...patch };
}

function errorsOf(d: ControllerDraft, taken: readonly string[] = []) {
  const r = validateDraft(d, taken, () => ULID);
  return 'errors' in r ? r.errors : {};
}

describe('parseAddress', () => {
  it('reads an IPv4 address with an optional port', () => {
    expect(parseAddress(' 10.0.0.40 ')).toEqual({ ip: '10.0.0.40', port: null });
    expect(parseAddress('192.168.1.7:6455')).toEqual({ ip: '192.168.1.7', port: 6455 });
    expect(parseAddress('010.000.000.040')).toEqual({ ip: '10.0.0.40', port: null });
  });

  it('explains what is wrong', () => {
    expect(parseAddress('')).toEqual({ error: 'Enter the controller’s IP address, e.g. 10.0.0.40.' });
    expect(parseAddress('wled-roof.local')).toEqual({
      error: 'Use the controller’s IP address; the engine does not look up host names.',
    });
    expect(parseAddress('10.0.0.256')).toEqual({ error: 'Each part of the address is 0–255.' });
    expect(parseAddress('10.0.0')).toHaveProperty('error');
    expect(parseAddress('10.0.0.4:0')).toEqual({ error: 'The port after “:” is a number, 1–65535.' });
    expect(parseAddress('10.0.0.4:70000')).toHaveProperty('error');
    expect(parseAddress('10.0.0.4:')).toHaveProperty('error');
  });
});

describe('validateDraft', () => {
  it('builds an Art-Net controller with absolute universes per port', () => {
    const r = validateDraft(
      draft({ name: ' Roof F16 ', ports: '3', universesPerPort: '4', firstUniverse: '8', colorOrder: 'GRB' }),
      ['Stage left'],
      () => ULID,
    );
    expect('value' in r).toBe(true);
    if (!('value' in r)) return;
    expect(r.value.controller).toEqual({
      id: ULID,
      name: 'Roof F16',
      transport: { Udp: { ip: '10.0.0.40', port: null } },
      output: { protocol: { type: 'ArtNet' } },
      enabled: true,
    });
    expect(r.value.ports.map((p) => [p.index, p.addressing, p.ic, p.color_order, p.runs])).toEqual([
      [0, { Absolute: { universe: 8, start_channel: 1 } }, 'ws2811', 'Grb', []],
      [1, { Absolute: { universe: 12, start_channel: 1 } }, 'ws2811', 'Grb', []],
      [2, { Absolute: { universe: 16, start_channel: 1 } }, 'ws2811', 'Grb', []],
    ]);
  });

  it('sACN by address is unicast; DDP ports are protocol-addressed', () => {
    const sacn = validateDraft(withProtocol(draft(), 'sacn'), [], () => ULID);
    expect('value' in sacn && sacn.value.controller.output).toEqual({
      protocol: { type: 'Sacn', transport: 'Unicast' },
    });
    expect('value' in sacn && sacn.value.ports[0]?.addressing).toEqual({ Absolute: { universe: 1, start_channel: 1 } });
    const ddp = validateDraft(withProtocol(draft({ ports: '2', address: '10.0.0.9:4049' }), 'ddp'), [], () => ULID);
    expect('value' in ddp && ddp.value.controller.transport).toEqual({ Udp: { ip: '10.0.0.9', port: 4049 } });
    expect('value' in ddp && ddp.value.ports.map((p) => p.addressing)).toEqual(['PortNative', 'PortNative']);
    expect(defaultOutput('ddp')).toEqual({ protocol: { type: 'Ddp' } });
  });

  it('switching protocol keeps universes in range', () => {
    expect(withProtocol(draft({ firstUniverse: '0' }), 'sacn').firstUniverse).toBe('1');
    expect(withProtocol(draft({ firstUniverse: '7' }), 'sacn').firstUniverse).toBe('7');
    expect(withProtocol(withProtocol(draft(), 'sacn'), 'artnet').firstUniverse).toBe('1');
  });

  it('reports each invalid field', () => {
    expect(errorsOf(draft({ name: '  ' })).name).toBe('Enter a name for the controller.');
    expect(errorsOf(draft({ name: 'stage LEFT' }), ['Stage left']).name).toBe(
      'Another controller already has this name.',
    );
    expect(errorsOf(draft({ address: 'nope' })).address).toBeDefined();
    expect(errorsOf(draft({ ports: '0' })).ports).toBe('Enter 1–48 ports.');
    expect(errorsOf(draft({ ports: '2.5' })).ports).toBeDefined();
    expect(errorsOf(draft({ universesPerPort: '65' })).universesPerPort).toBe('Enter 1–64 universes per port.');
    expect(errorsOf(draft({ startChannel: '513' })).startChannel).toBe('The start channel is 1–512.');
    expect(errorsOf(withProtocol(draft(), 'sacn'), []).firstUniverse).toBeUndefined();
    expect(errorsOf({ ...withProtocol(draft(), 'sacn'), firstUniverse: '0' }).firstUniverse).toBe(
      'sACN universes are 1–63999.',
    );
    expect(errorsOf(draft({ ports: '4', universesPerPort: '10', firstUniverse: '32760' })).firstUniverse).toBe(
      '4 ports × 10 universes from 32760 pass universe 32767.',
    );
    // DDP has no universes to check.
    expect(errorsOf(withProtocol(draft({ universesPerPort: 'x' }), 'ddp'))).toEqual({});
  });
});

describe('Add like this…', () => {
  const source: Controller = {
    id: 'c9',
    name: 'Roof WLED',
    transport: { Udp: { ip: '10.0.0.50', port: null } },
    output: { protocol: { type: 'Sacn', transport: 'Unicast', priority: 150 } },
    enabled: true,
    tags: [],
    vendor: null,
    ports: [
      {
        index: 0,
        kind: 'Pixel',
        addressing: { Absolute: { universe: 20, start_channel: 1 } },
        ic: 'sk6812_rgbw',
        color_order: { Custom: ['G', 'R', 'B', 'W'] },
        null_pixels_start: 1,
        null_pixels_end: 0,
        reverse: true,
        grouping: 'None',
        output: { max_current_a: 5 },
        max_pixels: 300,
        runs: [{ Gap: { nodes: 3 } }],
      },
      {
        index: 1,
        kind: 'Pixel',
        addressing: { Absolute: { universe: 23, start_channel: 1 } },
        ic: 'sk6812_rgbw',
        color_order: { Custom: ['G', 'R', 'B', 'W'] },
        null_pixels_start: 1,
        null_pixels_end: 0,
        reverse: true,
        grouping: 'None',
        output: { max_current_a: 5 },
        max_pixels: 300,
        runs: [],
      },
    ],
  };

  it('pre-fills everything but the address and copies the ports without runs', () => {
    const d = draftLike(source, ['Roof WLED']);
    expect(d).toMatchObject({
      name: 'Roof WLED 2',
      protocol: 'sacn',
      address: '',
      ports: '2',
      universesPerPort: '3',
      firstUniverse: '20',
      startChannel: '1',
      ic: 'sk6812_rgbw',
      colorOrder: 'GRBW',
    });
    expect(errorsOf(d, ['Roof WLED']).address).toBe('Enter the controller’s IP address, e.g. 10.0.0.40.');
    const r = validateDraft({ ...d, address: '10.0.0.51' }, ['Roof WLED'], () => ULID);
    expect('value' in r).toBe(true);
    if (!('value' in r)) return;
    expect(r.value.controller.output).toEqual(source.output);
    expect(r.value.ports).toEqual(source.ports.map((p) => ({ ...p, runs: [] })));
    // A third port repeats the last one's settings on the next universes.
    const three = validateDraft({ ...d, address: '10.0.0.51', ports: '3' }, [], () => ULID);
    expect('value' in three && three.value.ports[2]).toMatchObject({
      index: 2,
      reverse: true,
      addressing: { Absolute: { universe: 26, start_channel: 1 } },
    });
    // Another protocol drops the copied protocol settings.
    const ddp = validateDraft({ ...withProtocol(d, 'ddp'), address: '10.0.0.51' }, [], () => ULID);
    expect('value' in ddp && ddp.value.controller.output).toEqual({ protocol: { type: 'Ddp' } });
  });
});

describe('addControllerEdit', () => {
  it('is one envelope: add_controller with the client id, then set_ports, predicted at once', () => {
    const r = validateDraft(draft({ name: 'Roof', ports: '2' }), [], () => ULID);
    if (!('value' in r)) throw new Error('draft should be valid');
    const edit = addControllerEdit(r.value, 2);
    expect(edit.label).toBe('Add controller Roof');
    expect(edit.commands).toEqual([
      { kind: 'stage', args: { op: 'add_controller', controller: r.value.controller, index: 2 } },
      { kind: 'stage', args: { op: 'set_ports', controller: ULID, ports: r.value.ports } },
    ]);
    const doc = { stage: { controllers: { c1: { id: 'c1' } }, controller_order: ['c1', 'c2'] } };
    edit.predict(doc);
    expect(doc.stage.controller_order).toEqual(['c1', 'c2', ULID]);
    expect((doc.stage.controllers as Record<string, Json>)[ULID]).toMatchObject({
      id: ULID,
      name: 'Roof',
      ports: r.value.ports,
    });
  });
});

describe('Add controller sheet', () => {
  it('adds a controller by address in one undo entry and selects it', async () => {
    const h = renderShell({ path: '/output' });
    await h.connect();
    fireEvent.click(await screen.findByRole('button', { name: 'Add controller…' }));
    const dialog = screen.getByRole('dialog', { name: 'Add controller' });
    const name = within(dialog).getByRole('textbox', { name: 'Name' });
    expect(name).toHaveValue('Controller 1');
    expect(name).toHaveFocus();
    // Nothing is sent while the address is missing; the error shows on submit.
    fireEvent.click(within(dialog).getByRole('button', { name: 'Add controller' }));
    expect(within(dialog).getByText('Enter the controller’s IP address, e.g. 10.0.0.40.')).toBeInTheDocument();
    expect(within(dialog).getByRole('textbox', { name: 'Address' })).toHaveAttribute('aria-invalid', 'true');

    fireEvent.change(name, { target: { value: 'Roofline' } });
    fireEvent.click(within(dialog).getByRole('radio', { name: 'sACN' }));
    fireEvent.change(within(dialog).getByRole('textbox', { name: 'Address' }), { target: { value: '10.0.0.60' } });
    fireEvent.change(within(dialog).getByRole('textbox', { name: 'Ports' }), { target: { value: '2' } });
    fireEvent.change(within(dialog).getByRole('textbox', { name: 'Universes per port' }), { target: { value: '3' } });
    expect(within(dialog).getByTestId('add-controller-summary')).toHaveTextContent(
      '2 ports · universes 1–6 · from channel 1',
    );
    const before = h.m1a.engine.allReceived('cmd.apply').length;
    fireEvent.click(within(dialog).getByRole('button', { name: 'Add controller' }));
    await waitFor(() => {
      expect(screen.queryByRole('dialog', { name: 'Add controller' })).toBeNull();
    });
    const sent = h.m1a.engine.allReceived('cmd.apply').slice(before);
    expect(sent).toHaveLength(1);
    const stage = readStage(h.services.store.getState().doc.view['stage']).doc;
    const added = Object.values(stage.controllers).find((c) => c.name === 'Roofline');
    expect(added?.transport).toEqual({ Udp: { ip: '10.0.0.60', port: null } });
    expect(added?.ports.map((p) => p.addressing)).toEqual([
      { Absolute: { universe: 1, start_channel: 1 } },
      { Absolute: { universe: 4, start_channel: 1 } },
    ]);
    expect(stage.controller_order.at(-1)).toBe(added?.id);
    expect(await screen.findByRole('button', { name: 'Select controller Roofline' })).toHaveAttribute(
      'aria-pressed',
      'true',
    );
  });

  it('"Add like this…" pre-fills from a controller with an empty address', async () => {
    const h = renderShell({ path: '/output' });
    await h.connect();
    fireEvent.click(await screen.findByRole('button', { name: 'Add a controller like Stage left' }));
    const dialog = screen.getByRole('dialog', { name: 'Add a controller like Stage left' });
    expect(within(dialog).getByRole('textbox', { name: 'Name' })).toHaveValue('Stage left 2');
    expect(within(dialog).getByRole('textbox', { name: 'Address' })).toHaveValue('');
    expect(within(dialog).getByRole('textbox', { name: 'Address' })).toHaveFocus();
    expect(within(dialog).getByRole('textbox', { name: 'Ports' })).toHaveValue('2');
    expect(within(dialog).getByRole('radio', { name: 'Art-Net' })).toHaveAttribute('aria-checked', 'true');
    fireEvent.change(within(dialog).getByRole('textbox', { name: 'Address' }), { target: { value: 'stage-right' } });
    fireEvent.blur(within(dialog).getByRole('textbox', { name: 'Address' }));
    expect(
      within(dialog).getByText('Use the controller’s IP address; the engine does not look up host names.'),
    ).toBeInTheDocument();
    fireEvent.change(within(dialog).getByRole('textbox', { name: 'Address' }), { target: { value: '10.0.0.22' } });
    fireEvent.click(within(dialog).getByRole('button', { name: 'Add controller' }));
    await waitFor(() => {
      const stage = readStage(h.services.store.getState().doc.view['stage']).doc;
      const copy = Object.values(stage.controllers).find((c) => c.name === 'Stage left 2');
      expect(copy?.ports.map((p) => [p.index, p.ic, p.runs.length])).toEqual([
        [0, 'ws2811', 0],
        [1, 'ws2812b', 0],
      ]);
    });
  });
});
