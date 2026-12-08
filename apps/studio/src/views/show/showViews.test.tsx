import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { renderShell } from '../../../tests/unit/support/shellHarness';

describe('Show mode', () => {
  it('renders big track cards, the master fader and the safety row', async () => {
    const h = renderShell({ path: '/show' });
    await h.connect();
    await screen.findByTestId('show-mode');
    const tracks = screen.getByRole('group', { name: 'Tracks' });
    expect(within(tracks).getByRole('region', { name: 'Track Wash' })).toBeInTheDocument();
    expect(screen.getByRole('slider', { name: 'Master intensity' })).toHaveAttribute('aria-valuemax', '1');
    const safety = screen.getByRole('group', { name: 'Show safety' });
    expect(within(safety).getByRole('button', { name: 'Blackout' })).toBeInTheDocument();
    expect(within(safety).getByRole('button', { name: /Hold for Panic/ })).toBeInTheDocument();

    fireEvent.click(within(tracks).getByRole('button', { name: 'Mute Beams' }));
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/tracks/t2/mixer/mute')).toBe(true);
    });
  });

  it('locks the show: banner for everyone, edits refused, unlock restores editing (exit test 7)', async () => {
    const h = renderShell({ path: '/show' });
    await h.connect();
    fireEvent.click(await screen.findByRole('button', { name: 'Lock show' }));
    const banner = await screen.findByText(/Show locked by .* Edits are refused/);
    expect(banner).toBeInTheDocument();
    expect(h.m1a.engine.status.show_lock?.by).toBeGreaterThan(0);

    // A refused edit: the engine answers ShowLocked and the document is unchanged.
    fireEvent.click(screen.getByRole('button', { name: 'Mute Wash' }));
    await waitFor(() => {
      expect(h.m1a.engine.allReceived('cmd.apply').length).toBeGreaterThan(0);
    });
    await waitFor(() => {
      expect(screen.getAllByText('Mute Wash: the show is locked.').length).toBeGreaterThan(0);
    });
    expect(h.m1a.engine.getAt('/mixer/tracks/t1/mixer/mute')).toBe(false);

    fireEvent.click(screen.getByRole('button', { name: 'Unlock show' }));
    await waitFor(() => {
      expect(screen.queryByText(/Show locked by/)).not.toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('button', { name: 'Mute Wash' }));
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/tracks/t1/mixer/mute')).toBe(true);
    });
  });

  it('only offers the lock to admins and lets show_lock holders keep editing', async () => {
    const h = renderShell({
      path: '/show',
      engine: { permissions: ['doc.read', 'doc.edit', 'live.mix', 'live.output', 'output.blackout', 'show_lock'] },
    });
    await h.connect();
    await screen.findByTestId('show-mode');
    expect(screen.queryByRole('button', { name: 'Lock show' })).not.toBeInTheDocument();
    expect(screen.getByText('Only an admin can lock the show.')).toBeInTheDocument();
    h.m1a.engine.setStatus({ show_lock: { by: 9, name: 'FOH', since_ms: 0 } });
    expect(await screen.findByText(/Show locked by FOH .* Your session may still edit/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Mute Wash' }));
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/tracks/t1/mixer/mute')).toBe(true);
    });
  });

  it('refuses safety commands while disconnected (exit test 12)', async () => {
    const h = renderShell({ path: '/show' });
    await h.connect();
    const blackout = await screen.findByRole('button', { name: 'Blackout' });
    h.m1a.engine.dropAll();
    await waitFor(() => {
      expect(blackout).toHaveAttribute('aria-disabled', 'true');
    });
    fireEvent.click(blackout);
    expect(h.m1a.engine.allReceived('output.blackout')).toHaveLength(0);
  });

  it('stops every test pattern on entry, with a toast (07 §19.6 item 7)', async () => {
    const h = renderShell({ path: '/perform' });
    await h.connect();
    h.m1a.engine.setStatus({ overlays: [{ kind: 'test_pattern', pattern: { kind: 'solid_r' } }] });
    expect(h.m1a.engine.allReceived('output.test_pattern')).toHaveLength(0);
    fireEvent.keyDown(window, { key: '6', ctrlKey: true });
    await screen.findByTestId('show-mode');
    expect(await screen.findByText('Show mode stopped 1 test pattern.')).toBeInTheDocument();
    await waitFor(() => {
      expect(h.m1a.engine.allReceived('output.test_pattern').map((m) => m.params)).toContainEqual({ on: false });
    });
    expect(h.m1a.engine.allReceived('output.identify').map((m) => m.params)).toContainEqual({ on: false });
  });
});
