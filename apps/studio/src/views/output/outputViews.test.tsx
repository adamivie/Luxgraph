import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';

import { type Json, patchRun } from '@/model';

import { renderShell } from '../../../tests/unit/support/shellHarness';
import { describeFixCommand, guardrailTargetLabel } from './GuardrailsPanel';
import { installerFileName } from './InstallerSheet';
import { applyPatch, outputStoreFor } from './outputContext';
import { createOutputStore } from './outputStore';
import { overlayText, patternOf, targetParams, testPatternParams } from './tests';
import { walkStep } from './WalkPixels';
import { schematicPoints } from './WiringPicture';

function runsAt(h: ReturnType<typeof renderShell>, port: number): Json[] {
  const v = h.m1a.engine.getAt(`/stage/controllers/c1/ports/${String(port)}/runs`);
  return Array.isArray(v) ? (v as Json[]) : [];
}

describe('output helpers', () => {
  it('builds test pattern requests at full level by default, never capped', () => {
    const store = createOutputStore();
    expect(store.getState().testLevel).toBe(1);
    store.getState().setTestLevel(5);
    expect(store.getState().testLevel).toBe(1);
    expect(targetParams({ k: 'prop', id: 'p1' })).toEqual({ target: { prop: 'p1' } });
    expect(targetParams({ k: 'port', controller: 'c1', port: 1 })).toEqual({ controller: 'c1', port: 1 });
    expect(testPatternParams({ k: 'all' }, patternOf('chase', 8), 1)).toEqual({
      pattern: { kind: 'chase', speed_hz: 8 },
      on: true,
      level: 1,
    });
    expect(testPatternParams({ k: 'all' }, { kind: 'full_white' }, 1)['confirm']).toBe('hold-confirmed');
  });

  it('describes overlays, fixes, walks and file names', () => {
    const names = { controller: (id: string) => (id === 'c1' ? 'Falcon' : id), prop: (id: string) => id };
    expect(
      overlayText(
        { kind: 'test_pattern', controller: 'c1', port: 1, pattern: { kind: 'chase', speed_hz: null } },
        names,
      ),
    ).toBe('Test chase: Falcon port 2');
    expect(overlayText({ kind: 'identify_prop', prop: 'Arch' }, names)).toBe('Identify: Arch');
    expect(
      describeFixCommand({
        kind: 'stage',
        args: { op: 'set_start_address', run: { controller: 'c1', port: 1, index: 0 }, start: { kind: 'auto' } },
      }),
    ).toBe('set start address port 2 run 1 → auto');
    expect(
      describeFixCommand({
        kind: 'set',
        path: '/stage/controllers/c1/output/protocol/layout/split_pixels',
        value: false,
      }),
    ).toBe('set controllers/c1/output/protocol/layout/split_pixels → false');
    // Guardrail targets read like the port strips: names and 1-based ports and runs (W9).
    const ctrls = [{ controller: { id: 'c1', name: 'Roofline sACN' } }];
    expect(guardrailTargetLabel('/stage/controllers/c1/ports/0/runs/1', ctrls)).toBe('Roofline sACN · Port 1 · Run 2');
    expect(guardrailTargetLabel('controllers/c1/ports/2', ctrls)).toBe('Roofline sACN · Port 3');
    expect(guardrailTargetLabel('/stage/controllers/zz', ctrls)).toBe('zz');
    expect(guardrailTargetLabel('/stage/props/p1', ctrls)).toBe('props/p1');
    expect(walkStep(0, -1, 50)).toBe(49);
    expect(walkStep(49, 1, 50)).toBe(0);
    expect(installerFileName('Roofline sACN / left')).toBe('Roofline-sACN-left-installer.csv');
    const pts = schematicPoints([3, 3], 100, 50, 10);
    expect(pts.map((p) => Math.round(p.x))).toEqual([10, 50, 90, 90, 50, 10]);
  });
});

describe('Output mode', () => {
  it('draws port strips with derived ranges and patches, reorders and unpatches from the keyboard', async () => {
    const h = renderShell({ path: '/output' });
    await h.connect();
    const run = await screen.findByRole('button', { name: /^Truss · string 1: run 1, 50 pixels, U\d+\.1–U\d+\.150/ });
    expect(screen.getByRole('group', { name: 'Port 2 runs' })).toBeInTheDocument();

    // Delete unpatches (one undo entry); the string shows up as unpatched.
    fireEvent.keyDown(run, { key: 'Delete' });
    await waitFor(() => {
      expect(runsAt(h, 0)).toHaveLength(0);
    });
    expect(h.m1a.undoLabels().at(-1)).toMatch(/Unpatch/);

    // Select port 2, then Enter on the unpatched string patches it there.
    fireEvent.click(screen.getByRole('button', { name: /^Port 2 empty/ }));
    const str = await screen.findByRole('button', { name: /^Truss · string 1 50 px/ });
    fireEvent.click(str);
    await waitFor(() => {
      expect(runsAt(h, 1)).toHaveLength(1);
    });
    // The port inspector follows the selection.
    expect(await screen.findByRole('heading', { name: 'Stage left · Port 2' })).toBeInTheDocument();

    // Alt+↑ moves the run back to port 1.
    const moved = await screen.findByRole('button', { name: /^Truss · string 1: run 1/ });
    fireEvent.keyDown(moved, { key: 'ArrowUp', altKey: true });
    await waitFor(() => {
      expect(runsAt(h, 0)).toHaveLength(1);
    });
    expect(runsAt(h, 1)).toHaveLength(0);
  });

  it('finds an address and shows the readout', async () => {
    const h = renderShell({ path: '/output' });
    await h.connect();
    const run = await screen.findByRole('button', { name: /^Truss · string 1: run 1/ });
    const universe = /U(\d+)\.1–/.exec(run.getAttribute('aria-label') ?? '')?.[1] ?? '1';
    const input = screen.getByRole('textbox', { name: 'Find address' });
    fireEvent.change(input, { target: { value: 'nonsense' } });
    fireEvent.click(screen.getByRole('button', { name: 'Find' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('Type a universe and channel');
    fireEvent.change(input, { target: { value: `U${universe}.4` } });
    fireEvent.click(screen.getByRole('button', { name: 'Find' }));
    const bar = screen.getByRole('region', { name: 'Address readout' });
    await waitFor(() => {
      expect(bar).toHaveTextContent('Truss · pixel 2 · component');
    });
    // The found pixel is lit through walk (single node on the prop, full level).
    await waitFor(() => {
      expect(h.m1a.engine.status.overlays?.[0]).toMatchObject({ kind: 'test_pattern', prop: 'p1' });
    });
    expect(within(bar).getByText('Walking')).toBeInTheDocument();
    fireEvent.click(within(bar).getByRole('button', { name: 'Stop walk' }));
    await waitFor(() => {
      expect(h.m1a.engine.status.overlays ?? []).toHaveLength(0);
    });
  });

  it('shows guardrails and applies a one-click fix as one undo entry', async () => {
    const h = renderShell({ path: '/output' });
    await h.connect();
    await screen.findByRole('button', { name: /^Truss · string 1: run 1/ });
    const first = h.m1a.engine.patch.summary(h.m1a.engine.getAt(''), 1, { detail: true }).controllers[0]?.ports[0]
      ?.first;
    if (first === null || first === undefined) throw new Error('expected a derived start');
    const ok = await applyPatch(
      h.services,
      patchRun(
        {
          String: {
            emitter: { Prop: 'p1' },
            string: 0,
            nodes: null,
            mirror: true,
            start: { kind: 'pin', universe: first.universe, channel: 1 },
          },
        },
        { controller: 'c1', port: 1, index: 0 },
      ),
    );
    expect(ok).toBe(true);
    fireEvent.click(await screen.findByRole('tab', { name: /^Guardrails \(1\)/ }));
    const list = await screen.findByRole('list', { name: 'Guardrails' });
    const fix = within(list).getAllByRole('button')[0];
    if (fix === undefined) throw new Error('expected a fix button');
    const label = fix.textContent;
    fireEvent.click(fix);
    await waitFor(() => {
      expect(h.m1a.undoLabels().at(-1)).toBe(`S0806: ${label}`);
    });
    expect(await screen.findByText(/No patch problems/)).toBeInTheDocument();
  });

  it('runs the colour-order wizard against the port and applies the answer', async () => {
    const h = renderShell({ path: '/output' });
    await h.connect();
    fireEvent.click(await screen.findByRole('button', { name: /^Port 1 1 run/ }));
    fireEvent.click(await screen.findByRole('button', { name: 'Wizard…' }));
    const dialog = await screen.findByRole('dialog');
    fireEvent.click(within(dialog).getByRole('button', { name: 'Start' }));
    await waitFor(() => {
      expect(h.m1a.engine.status.overlays?.[0]).toMatchObject({ kind: 'wire_byte', controller: 'c1', port: 0 });
    });
    for (const c of ['Green', 'Red', 'Blue']) fireEvent.click(within(dialog).getByRole('button', { name: c }));
    fireEvent.click(await within(dialog).findByRole('button', { name: 'Apply GRB' }));
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/stage/controllers/c1/ports/0/color_order')).toBe('Grb');
    });
    expect(await within(dialog).findByRole('status')).toHaveTextContent('Port 1 now sends G R B');
    fireEvent.click(within(dialog).getByRole('button', { name: 'Done' }));
    await waitFor(() => {
      expect(h.m1a.engine.status.overlays ?? []).toHaveLength(0);
    });
  });

  it('identifies a controller at full level and lists the active test', async () => {
    const h = renderShell({ path: '/output' });
    await h.connect();
    fireEvent.click(await screen.findByRole('button', { name: 'Identify Stage left' }));
    const chip = await screen.findByRole('button', { name: /Tests running/ });
    fireEvent.click(chip);
    const stop = await screen.findByRole('button', { name: 'Stop Identify: Stage left' });
    fireEvent.click(stop);
    await waitFor(() => {
      expect(h.m1a.engine.status.overlays ?? []).toHaveLength(0);
    });
  });

  it('blackout shows NOT SENT while disconnected and is confirmed by the engine while connected', async () => {
    const h = renderShell({ path: '/output' });
    await h.connect();
    const button = await screen.findByRole('button', { name: 'Output blackout' });
    fireEvent.pointerDown(button, { button: 0 });
    await waitFor(() => {
      expect(h.m1a.engine.status.blackout).toBe(true);
    });
    await waitFor(() => {
      expect(button).toHaveAttribute('aria-pressed', 'true');
    });
    fireEvent.pointerDown(button, { button: 0 });
    await waitFor(() => {
      expect(h.m1a.engine.status.blackout).toBe(false);
    });

    act(() => {
      h.m1a.engine.refuseConnections = true;
      h.m1a.engine.dropAll();
    });
    await screen.findByText(/Reconnecting to the engine/);
    fireEvent.pointerDown(screen.getByRole('button', { name: 'Output blackout' }), { button: 0 });
    expect(await screen.findByText('NOT SENT — engine unreachable')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Output blackout' })).toHaveAttribute('aria-pressed', 'false');
  });

  it('opens the power panel from the top bar chip and shows PSU meters and limiting', async () => {
    const h = renderShell({ path: '/perform' });
    await h.connect();
    // No PSUs: no power chip.
    expect(screen.queryByRole('button', { name: /^Power/ })).toBeNull();
    act(() => {
      h.m1a.engine.injectPatch([
        {
          op: 'add',
          path: '/stage/power',
          value: {
            psus: [
              { id: 'psu1', name: 'Roof PSU', voltage_v: 5, rated_a: 10, derate: 0.8, enabled: true },
              { id: 'psu2', name: 'Bench PSU', voltage_v: 12, rated_a: 5, derate: 1, enabled: false },
            ],
            zones: [{ id: 'z1', name: 'Roof', psu: 'psu1', max_a: null }],
            global_cap_a: null,
            policy_default: 'Proportional',
            attack_ms: 0,
            release_ms: 500,
          },
        },
      ]);
    });
    // The mock draws half of each rating at full master: 5 A of 8 A usable is 63 %.
    const chip = await screen.findByRole('button', { name: /^Power\s*63%/ });
    expect(chip).toHaveAttribute('data-state', 'ok');
    fireEvent.click(chip);
    await waitFor(() => {
      expect(h.history.getPath()).toBe('/output');
    });
    const table = await screen.findByRole('table', { name: 'Power supplies' });
    expect(screen.getByRole('tab', { name: 'Power' })).toHaveAttribute('aria-selected', 'true');
    const roof = within(table).getByText('Roof PSU').closest('tr');
    expect(roof).not.toBeNull();
    expect(roof).toHaveTextContent('5.0 A');
    expect(roof).toHaveTextContent('25 W');
    expect(within(roof as HTMLElement).getByRole('meter', { name: 'Roof PSU load' })).toHaveAttribute(
      'aria-valuetext',
      '5.0 of 10.0 A',
    );
    expect(within(table).getByText('Bench PSU').closest('tr')).toHaveTextContent('Estimate only');

    // The limiter engages on the roof PSU, then the engine reports sustained limiting.
    act(() => {
      h.m1a.engine.setPowerMeters([
        { psu: 'psu1', est_a: 12, out_a: 8, gain_min: 0.6, limiting: true, est_w: 60 },
        { psu: 'psu2', est_a: 1, out_a: 1, gain_min: 1, limiting: false, est_w: 12 },
      ]);
    });
    await waitFor(() => {
      expect(within(table).getByText('Roof PSU').closest('tr')).toHaveTextContent('12.0 → 8.0 A');
    });
    expect(within(table).getByText('Roof PSU').closest('tr')).toHaveTextContent('60%');
    const limiting = screen.getByRole('button', { name: /^Power limiting/ });
    expect(limiting).toHaveAttribute('data-state', 'warn');
    act(() => {
      h.m1a.engine.setStatus({ health_issues: [{ kind: 'power_limiting', psu: 'psu1', since_ms: 1 }] });
    });
    await waitFor(() => {
      expect(within(table).getByText('Roof PSU').closest('tr')).toHaveTextContent('Sustained limiting');
    });
    expect(screen.getByRole('button', { name: /^Power limiting/ })).toHaveAttribute(
      'title',
      expect.stringContaining('Roof PSU: sustained limiting') as string,
    );
  });

  it('downloads the installer sheet as CSV', async () => {
    const h = renderShell({ path: '/output' });
    await h.connect();
    outputStoreFor(h.services).getState().setPanel('installer');
    const download = await screen.findByRole('button', { name: 'Download CSV for Stage left' });
    const table = screen.getByRole('table', { name: 'Stage left runs' });
    expect(within(table).getAllByRole('row')).toHaveLength(2);
    expect(within(table).getByText('Truss')).toBeInTheDocument();
    const urls: Blob[] = [];
    const create = vi.spyOn(URL, 'createObjectURL').mockImplementation((b: Blob | MediaSource) => {
      if (b instanceof Blob) urls.push(b);
      return 'blob:test';
    });
    const revoke = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => undefined);
    try {
      fireEvent.click(download);
      expect(urls).toHaveLength(1);
      const text = await urls[0]?.text();
      expect(text?.split('\r\n')[0]).toBe(
        '"Port","Run","Prop","String","Pixels","Start","End","IC","Colour order","Null pixels (start / end)","Notes"',
      );
      expect(text).toContain('"1","1","Truss","1","50"');
    } finally {
      create.mockRestore();
      revoke.mockRestore();
    }
  });
});
