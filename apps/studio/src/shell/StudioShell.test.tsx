import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { renderShell } from '../../tests/unit/support/shellHarness';

const modeTabs = () => within(screen.getByRole('tablist', { name: 'Workspace modes' })).getAllByRole('tab');

describe('StudioShell', () => {
  it('opens the last mode, shows the mode tabs and the connection screen before connecting', async () => {
    const h = renderShell({ path: '/' });
    await waitFor(() => {
      expect(h.history.getPath()).toBe('/stage');
    });
    expect(modeTabs().map((t) => t.textContent)).toEqual(['Stage', 'Content', 'Perform', 'Arrange', 'Output', 'Show']);
    expect(screen.getByRole('heading', { name: 'Connect to an engine' })).toBeInTheDocument();
    expect(screen.getByLabelText('Engine address')).toHaveValue('ws://engine.test:7700/ws');

    fireEvent.click(screen.getByRole('tab', { name: 'Output' }));
    expect(h.history.getPath()).toBe('/output');
    await waitFor(() => {
      expect(h.services.store.getState().ui.mode).toBe('output');
    });
    expect(screen.getByRole('tab', { name: 'Output' })).toHaveAttribute('aria-selected', 'true');
    expect(h.services.prefs.get('view.lastMode', (v) => v, null)).toBe('output');
  });

  it('connects from the connection screen and shows the mixer bound to the document', async () => {
    const h = renderShell({ path: '/perform' });
    fireEvent.click(screen.getByRole('button', { name: 'Connect' }));
    await waitFor(() => {
      expect(screen.getByRole('group', { name: 'Mixer' })).toBeInTheDocument();
    });
    const strips = within(screen.getByRole('group', { name: 'Mixer' })).getAllByRole('region');
    expect(strips.map((s) => s.getAttribute('aria-label'))).toEqual([
      'Track Wash',
      'Track Beams',
      'Track Strobe',
      'Master',
    ]);
    expect(screen.getByRole('slider', { name: 'Wash opacity' })).toHaveAttribute('aria-valuenow', '0.8');
    expect(h.services.prefs.get('engine.url', (v) => v, null)).toBe('ws://engine.test:7700/ws');
  });

  it('streams a fader gesture as live.set and commits it to the document path', async () => {
    const h = renderShell({ path: '/perform' });
    await h.connect();
    const fader = await screen.findByRole('slider', { name: 'Beams opacity' });
    act(() => {
      fader.focus();
    });
    fireEvent.keyDown(fader, { key: 'ArrowDown' });
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/tracks/t2/mixer/opacity')).toBeLessThan(1);
    });
    const begins = h.m1a.engine.allReceived('gesture.begin');
    expect(begins.at(-1)?.params).toMatchObject({ paths: ['/tracks/t2/mixer/opacity'] });
    // The whole gesture is ONE undo entry, labelled like the engine's batch label.
    expect(h.m1a.undoLabels()).toEqual(['Set opacity']);
    await waitFor(() => {
      expect(Number(screen.getByRole('slider', { name: 'Beams opacity' }).getAttribute('aria-valuenow'))).toBeLessThan(
        1,
      );
    });
  });

  it('mutes a track with a snake_case set command and undoes it from the palette', async () => {
    const h = renderShell({ path: '/perform' });
    await h.connect();
    fireEvent.click(await screen.findByRole('button', { name: 'Mute Wash' }));
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/tracks/t1/mixer/mute')).toBe(true);
    });
    const applies = h.m1a.engine.allReceived('cmd.apply');
    expect(applies.at(-1)?.params).toMatchObject({
      commands: [{ kind: 'set', args: { path: '/mixer/tracks/t1/mixer/mute', value: true } }],
    });
    await waitFor(() => {
      expect(h.services.store.getState().history.canUndo).toBe(true);
    });

    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    const input = await screen.findByRole('combobox');
    fireEvent.change(input, { target: { value: 'undo' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/tracks/t1/mixer/mute')).toBe(false);
    });
    expect(h.m1a.engine.allReceived('undo')).toHaveLength(1);
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Mute Wash' })).toHaveAttribute('aria-pressed', 'false');
    });
  });

  it('changes a blend mode from the strip menu', async () => {
    const h = renderShell({ path: '/perform' });
    await h.connect();
    fireEvent.click(await screen.findByRole('button', { name: 'Strobe blend mode: Normal' }));
    fireEvent.click(await screen.findByRole('menuitemradio', { name: 'Screen' }));
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/tracks/t3/mixer/blend')).toBe('Screen');
    });
  });

  it('shows a reconnect banner while the engine is unreachable and clears it after reconnecting', async () => {
    const h = renderShell({ path: '/perform' });
    await h.connect();
    act(() => {
      h.m1a.engine.refuseConnections = true;
      h.m1a.engine.dropAll();
    });
    expect(await screen.findByText(/Reconnecting to the engine/)).toBeInTheDocument();
    // The workspace stays usable while reconnecting.
    expect(screen.getByRole('group', { name: 'Mixer' })).toBeInTheDocument();
    act(() => {
      h.m1a.engine.refuseConnections = false;
    });
    fireEvent.click(screen.getByRole('button', { name: 'Retry now' }));
    await waitFor(() => {
      expect(screen.queryByText(/Reconnecting to the engine/)).not.toBeInTheDocument();
    });
    expect(h.services.store.getState().conn.state.kind).toBe('live');
  });

  it('offers Undo in the History panel only while connected', async () => {
    const h = renderShell({ path: '/perform' });
    await h.connect();
    fireEvent.click(await screen.findByRole('button', { name: 'Mute Wash' }));
    await waitFor(() => {
      expect(h.services.store.getState().history.canUndo).toBe(true);
    });
    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    const input = await screen.findByRole('combobox');
    fireEvent.change(input, { target: { value: 'Show History panel' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    const undo = await screen.findByRole('button', { name: 'Undo' });
    await waitFor(() => {
      expect(undo).not.toHaveAttribute('aria-disabled');
    });
    act(() => {
      h.m1a.engine.refuseConnections = true;
      h.m1a.engine.dropAll();
    });
    await screen.findByText(/Reconnecting to the engine/);
    // The engine keeps the history; nothing can be undone until it is reachable again.
    expect(screen.getByRole('button', { name: 'Undo' })).toHaveAttribute('aria-disabled', 'true');
  });

  it('lists controllers with health chips in Output mode', async () => {
    const h = renderShell({ path: '/output' });
    await h.connect();
    act(() => {
      h.m1a.engine.setDevices({
        devices: [
          { device: 'c1', state: 'Online', reasons: [], fps: 44, rtt_ms: 2 },
          { device: 'c2', state: 'Disabled', reasons: [] },
        ],
      });
    });
    const table = await screen.findByRole('table', { name: 'Controllers' });
    const [first, second, ...rest] = within(table).getAllByRole('row').slice(1);
    if (first === undefined || second === undefined) throw new Error('expected two controller rows');
    expect(rest).toHaveLength(0);
    await waitFor(() => {
      expect(within(first).getByText('Online')).toBeInTheDocument();
    });
    expect(within(first).getByText('10.0.0.21:6454')).toBeInTheDocument();
    expect(within(second).getByText('Disabled')).toBeInTheDocument();

    fireEvent.click(within(second).getByRole('button', { name: 'Output enabled: Backdrop' }));
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/stage/controllers/c2/enabled')).toBe(true);
    });
  });

  it('resizes a dock area from the keyboard and persists the layout per project', async () => {
    const h = renderShell({ path: '/stage' });
    await h.connect();
    const splitter = screen.getByRole('separator', { name: 'Resize left area' });
    expect(splitter).toHaveAttribute('aria-valuenow', '248');
    fireEvent.keyDown(splitter, { key: 'ArrowRight' });
    expect(splitter).toHaveAttribute('aria-valuenow', '264');
    await waitFor(() => {
      const saved = h.services.prefs.get(
        'layout:/shows/Demo Show',
        (v) => v as { modes: { stage: { left: { size: number } } } },
        null,
      );
      expect(saved?.modes.stage.left.size).toBe(264);
    });
  });
});

describe('presence and display name (W10, 07 §14.5)', () => {
  it('publishes presence and the display name, and counts the connected clients', async () => {
    const h = renderShell({ path: '/perform' });
    await h.connect();
    await waitFor(() => {
      expect(h.m1a.engine.allReceived('presence.set').map((m) => m.params)).toContainEqual({
        mode: 'perform',
        selection: [],
      });
    });
    expect(await screen.findByTestId('clients-count')).toHaveTextContent('clients 1');
    // The default display name is "Studio" and the first 4 characters of the instance id.
    await waitFor(() => {
      const names = h.m1a.engine.allReceived('session.set').flatMap((m) => {
        const p = m.params as { name?: unknown };
        return typeof p.name === 'string' ? [p.name] : [];
      });
      expect(names.at(-1)).toMatch(/^Studio [0-9a-f]{4}$/);
    });
    act(() => {
      h.services.prefs.set('user.displayName', 'FOH');
    });
    await waitFor(() => {
      expect(h.m1a.engine.allReceived('session.set').map((m) => m.params)).toContainEqual({ name: 'FOH' });
    });
  });
});
