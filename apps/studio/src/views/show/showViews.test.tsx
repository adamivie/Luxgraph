import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { submitSet } from '@/shell';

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

    // Show mode is live-only (07 §14.4): mute is a live override, never a document edit.
    fireEvent.click(within(tracks).getByRole('button', { name: 'Mute Beams' }));
    await waitFor(() => {
      expect(h.m1a.engine.liveValueOf('/tracks/t2/mixer/mute')).toBe(1);
    });
    expect(h.m1a.engine.getAt('/mixer/tracks/t2/mixer/mute')).toBe(false);
    expect(h.m1a.engine.allReceived('cmd.apply')).toHaveLength(0);
    // The values frame reaches the card: it shows pressed and carries the live badge.
    await waitFor(() => {
      expect(within(tracks).getByRole('button', { name: 'Mute Beams' })).toHaveAttribute('aria-pressed', 'true');
    });
    const badge = await within(tracks).findByRole('button', { name: /Live override on .*Beams.*press to release/ });
    fireEvent.click(badge);
    await waitFor(() => {
      expect(h.m1a.engine.liveValueOf('/tracks/t2/mixer/mute')).toBe(0);
    });
    expect(h.m1a.engine.undoLabels()).toHaveLength(0);
  });

  it('locks the show: banner for everyone, edits refused, unlock restores editing (exit test 7)', async () => {
    const h = renderShell({ path: '/show' });
    await h.connect();
    fireEvent.click(await screen.findByRole('button', { name: 'Lock show' }));
    const banner = await screen.findByText(/Show locked by .* Edits are refused/);
    expect(banner).toBeInTheDocument();
    expect(h.m1a.engine.status.show_lock?.by).toBeGreaterThan(0);

    // Live control keeps working under the lock (01 §12.3).
    fireEvent.click(screen.getByRole('button', { name: 'Mute Wash' }));
    await waitFor(() => {
      expect(h.m1a.engine.liveValueOf('/tracks/t1/mixer/mute')).toBe(1);
    });
    // A refused edit: the engine answers ShowLocked and the document is unchanged.
    void submitSet(h.services, '/mixer/tracks/t1/mixer/solo', true, 'Solo Wash');
    await waitFor(() => {
      expect(screen.getAllByText('Solo Wash: the show is locked.').length).toBeGreaterThan(0);
    });
    expect(h.m1a.engine.getAt('/mixer/tracks/t1/mixer/solo')).toBe(false);

    fireEvent.click(screen.getByRole('button', { name: 'Unlock show' }));
    await waitFor(() => {
      expect(screen.queryByText(/Show locked by/)).not.toBeInTheDocument();
    });
    void submitSet(h.services, '/mixer/tracks/t1/mixer/solo', true, 'Solo Wash');
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/tracks/t1/mixer/solo')).toBe(true);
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
    void submitSet(h.services, '/mixer/tracks/t1/mixer/solo', true, 'Solo Wash');
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/tracks/t1/mixer/solo')).toBe(true);
    });
  });

  it('moves a locked-out session to Show, disables edit modes with the reason and offers the way back (W6)', async () => {
    const h = renderShell({
      path: '/perform',
      engine: { permissions: ['doc.read', 'doc.edit', 'live.mix', 'live.output', 'live.launch'] },
    });
    await h.connect();
    h.m1a.engine.setStatus({ show_lock: { by: 9, name: 'FOH', since_ms: 0 } });
    await screen.findByTestId('show-mode');
    // The session tells the engine it is in Show mode (no undo entries for live moves).
    await waitFor(() => {
      expect(h.m1a.engine.allReceived('session.set').map((m) => m.params)).toContainEqual({ mode: 'show' });
    });
    const tabs = screen.getByRole('tablist', { name: 'Workspace modes' });
    const stage = within(tabs).getByRole('tab', { name: 'Stage' });
    expect(stage).toHaveAttribute('aria-disabled', 'true');
    expect(stage).toHaveAttribute('title', 'Show locked by FOH');
    expect(within(tabs).getByRole('tab', { name: 'Show' })).not.toHaveAttribute('aria-disabled');
    // Ctrl+1 says why instead of switching.
    fireEvent.keyDown(window, { key: '1', ctrlKey: true });
    expect(await screen.findByText(/Stage is not available: show locked by FOH\./)).toBeInTheDocument();
    expect(screen.getByTestId('show-mode')).toBeInTheDocument();
    // An edit attempt that is still reachable is sent; the refusal is said in the lock banner.
    void submitSet(h.services, '/mixer/tracks/t1/mixer/solo', true, 'Solo Wash');
    expect(await screen.findByText(/Solo Wash refused: show locked by FOH\./)).toBeInTheDocument();

    h.m1a.engine.setStatus({ show_lock: null });
    expect(await screen.findByText('Show unlocked by FOH.')).toBeInTheDocument();
    expect(screen.getByTestId('show-mode')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Back to Perform' }));
    await waitFor(() => {
      expect(screen.queryByTestId('show-mode')).not.toBeInTheDocument();
    });
    await waitFor(() => {
      expect(
        h.m1a.engine
          .allReceived('session.set')
          .map((m) => m.params)
          .at(-1),
      ).toEqual({ mode: 'edit' });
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

  it('keeps the admin lock toggle, disabled with the reason, while disconnected', async () => {
    const h = renderShell({ path: '/show' });
    await h.connect();
    const toggle = await screen.findByRole('button', { name: 'Lock show' });
    h.m1a.engine.dropAll();
    await waitFor(() => {
      expect(toggle).toHaveAttribute('aria-disabled', 'true');
    });
    expect(toggle).toHaveAttribute('title', expect.stringMatching(/Not connected to the engine/));
    expect(screen.queryByText('Only an admin can lock the show.')).not.toBeInTheDocument();
    fireEvent.click(toggle);
    expect(h.m1a.engine.allReceived('sys.config.set')).toHaveLength(0);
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
