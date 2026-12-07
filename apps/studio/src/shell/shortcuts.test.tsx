import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { renderShell } from '../../tests/unit/support/shellHarness';

describe('keyboard shortcuts and menus', () => {
  it('switches modes with Mod+number and ignores plain keys typed into text fields', async () => {
    const h = renderShell({ path: '/stage' });
    fireEvent.keyDown(window, { key: '3', ctrlKey: true });
    expect(h.history.getPath()).toBe('/perform');
    const address = screen.getByRole('textbox', { name: 'Engine address' });
    // Mode shortcuts work in text fields (they carry Mod) …
    fireEvent.keyDown(address, { key: '5', ctrlKey: true });
    expect(h.history.getPath()).toBe('/output');
    // … single-key shortcuts do not.
    fireEvent.keyDown(address, { key: '?' });
    expect(screen.queryByRole('dialog', { name: 'Keyboard shortcuts' })).not.toBeInTheDocument();
    fireEvent.keyDown(window, { key: '?' });
    expect(await screen.findByRole('dialog', { name: 'Keyboard shortcuts' })).toBeInTheDocument();
  });

  it('opens the palette with Ctrl+K and runs a filtered action', async () => {
    const h = renderShell({ path: '/stage' });
    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    const input = await screen.findByRole('combobox');
    expect(input).toHaveFocus();
    fireEvent.change(input, { target: { value: '>output mode' } });
    const options = screen.getAllByRole('option');
    expect(options[0]).toHaveTextContent('Go to Output mode');
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(h.history.getPath()).toBe('/output');
    await waitFor(() => {
      expect(screen.queryByRole('combobox')).not.toBeInTheDocument();
    });
    // Recently used actions come first next time (unless disabled: Output is the current mode).
    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    fireEvent.change(await screen.findByRole('combobox'), { target: { value: 'perform mode' } });
    fireEvent.keyDown(screen.getByRole('combobox'), { key: 'Enter' });
    expect(h.history.getPath()).toBe('/perform');
    await waitFor(() => {
      expect(screen.queryByRole('combobox')).not.toBeInTheDocument();
    });
    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    expect((await screen.findAllByRole('option'))[0]).toHaveTextContent('Go to Output mode');
    fireEvent.keyDown(screen.getByRole('combobox'), { key: 'Escape' });
    await waitFor(() => {
      expect(screen.queryByRole('combobox')).not.toBeInTheDocument();
    });
  });

  it('reveals a track from the palette (@ provider) in Perform mode', async () => {
    const h = renderShell({ path: '/stage' });
    await h.connect();
    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    fireEvent.change(await screen.findByRole('combobox'), { target: { value: '@beams' } });
    fireEvent.keyDown(screen.getByRole('combobox'), { key: 'Enter' });
    expect(h.history.getPath()).toBe('/perform');
    expect(h.services.ui.getState().selection).toEqual({ k: 'track', id: 't2' });
  });

  it('opens a context menu from the keyboard (Shift+F10) and runs an item', async () => {
    const h = renderShell({ path: '/perform' });
    await h.connect();
    const strip = await screen.findByRole('region', { name: 'Track Strobe' });
    fireEvent.keyDown(strip, { key: 'F10', shiftKey: true });
    const menu = await screen.findByRole('menu', { name: 'Strobe track' });
    const items = within(menu).getAllByRole('menuitem');
    expect(items.map((i) => i.textContent)).toEqual([
      'Mute',
      'Solo',
      'Reset opacity',
      'Reset intensity',
      'Show in inspector',
    ]);
    fireEvent.click(within(menu).getByRole('menuitem', { name: 'Solo' }));
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/tracks/t3/mixer/solo')).toBe(true);
    });
    expect(screen.queryByRole('menu')).not.toBeInTheDocument();
  });

  it('moves a panel to another dock area from the area context menu', async () => {
    const h = renderShell({ path: '/stage' });
    await h.connect();
    const bottom = screen.getByRole('region', { name: 'Bottom panels' });
    fireEvent.contextMenu(within(bottom).getByRole('tablist'));
    fireEvent.click(await screen.findByRole('menuitem', { name: 'Move Diagnostics to right area' }));
    const right = screen.getByRole('region', { name: 'Right panels' });
    expect(within(right).getByRole('tab', { name: 'Diagnostics' })).toHaveAttribute('aria-selected', 'true');
    expect(
      within(screen.getByRole('region', { name: 'Bottom panels' })).queryByRole('tab', { name: 'Diagnostics' }),
    ).toBeNull();
    expect(h.services.ui.getState().layout.modes.stage.right.panels).toEqual(['inspector', 'diagnostics']);
  });

  it('shows undo history from the engine and jumps back', async () => {
    const h = renderShell({ path: '/stage' });
    await h.connect();
    fireEvent.click(screen.getByRole('tab', { name: 'History' }));
    expect(await screen.findByText(/Nothing to undo yet/)).toBeInTheDocument();
    const sync = h.services.host.connection?.sync;
    if (sync === undefined) throw new Error('no sync');
    await act(async () => {
      await sync.submit({
        commands: [{ kind: 'set', args: { path: '/mixer/tracks/t1/mixer/mute', value: true } }],
        label: 'Mute Wash',
      });
      await sync.submit({
        commands: [{ kind: 'set', args: { path: '/mixer/tracks/t2/mixer/mute', value: true } }],
        label: 'Mute Beams',
      });
    });
    const list = await screen.findByRole('list', { name: 'Undo history' });
    await waitFor(() => {
      expect(
        within(list)
          .getAllByRole('button')
          .map((b) => b.textContent),
      ).toEqual([expect.stringContaining('Mute Beams'), expect.stringContaining('Mute Wash')]);
    });
    fireEvent.click(within(list).getByRole('button', { name: 'Revert to Mute Wash' }));
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/tracks/t2/mixer/mute')).toBe(false);
    });
    expect(h.m1a.engine.getAt('/mixer/tracks/t1/mixer/mute')).toBe(true);
  });
});
