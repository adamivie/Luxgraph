import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { demoDocument } from '../../../tests/mock-engine/demoProject';
import { renderShell } from '../../../tests/unit/support/shellHarness';

const DEMO = '/shows/Demo Show';

async function runPalette(command: string): Promise<void> {
  fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
  const input = await screen.findByRole('combobox');
  fireEvent.change(input, { target: { value: command } });
  fireEvent.keyDown(input, { key: 'Enter' });
}

const muteButton = (track: string) => screen.getByRole('button', { name: `Mute ${track}` });

describe('project dialogs (project.new / open / save / save_as / recover)', () => {
  it('edits, undoes, redoes, saves, creates a new project and reopens the saved one', async () => {
    const h = renderShell({ path: '/perform' });
    await h.connect();
    const engine = h.m1a.engine;

    // Edit + undo + redo.
    fireEvent.click(await screen.findByRole('button', { name: 'Mute Wash' }));
    await waitFor(() => {
      expect(engine.getAt('/mixer/tracks/t1/mixer/mute')).toBe(true);
    });
    await runPalette('undo');
    await waitFor(() => {
      expect(muteButton('Wash')).toHaveAttribute('aria-pressed', 'false');
    });
    await runPalette('redo');
    await waitFor(() => {
      expect(muteButton('Wash')).toHaveAttribute('aria-pressed', 'true');
    });
    expect(engine.undoLabels()).toEqual(['Mute Wash']);
    expect(h.services.store.getState().status.engine?.dirty).toBe(true);

    // Save in place (Mod+S).
    fireEvent.keyDown(window, { key: 's', ctrlKey: true });
    await waitFor(() => {
      expect(h.services.store.getState().status.engine?.dirty).toBe(false);
    });
    expect(engine.allReceived('project.save')).toHaveLength(1);
    expect(
      (engine.files.get(DEMO)?.doc['mixer'] as { tracks: { t1: { mixer: { mute: boolean } } } }).tracks.t1.mixer.mute,
    ).toBe(true);

    // New project: the path follows the name, next to the open project.
    await runPalette('New project');
    const dialog = await screen.findByRole('dialog', { name: 'New project' });
    fireEvent.change(within(dialog).getByLabelText('Name'), { target: { value: 'Club Night' } });
    expect(within(dialog).getByLabelText('Project folder on the engine')).toHaveValue('/shows/Club Night');
    fireEvent.click(within(dialog).getByRole('button', { name: 'Create' }));
    await waitFor(() => {
      expect(h.services.store.getState().status.engine?.project).toBe('/shows/Club Night');
    });
    expect(engine.allReceived('project.new').at(-1)?.params).toEqual({ path: '/shows/Club Night', name: 'Club Night' });
    // The new (empty) document replaced the old one: no strips, nothing to undo, rev restarted.
    await waitFor(() => {
      expect(screen.queryByRole('button', { name: 'Mute Wash' })).toBeNull();
    });
    expect(h.services.store.getState().doc.rev).toBe(0);
    expect(h.services.store.getState().history.canUndo).toBe(false);

    // Reopen the saved project from the recent list.
    await runPalette('Open project');
    const open = await screen.findByRole('dialog', { name: 'Open project' });
    const recent = await within(open).findByRole('list', { name: 'Recent projects' });
    // The engine's list (`project.list_recent`), newest first, with names.
    expect(
      within(recent)
        .getAllByRole('button')
        .map((b) => b.getAttribute('aria-label')),
    ).toEqual(['Club Night (/shows/Club Night)', 'Demo Show (/shows/Demo Show)']);
    fireEvent.click(within(recent).getByRole('button', { name: 'Demo Show (/shows/Demo Show)' }));
    expect(within(open).getByLabelText('Project path on the engine')).toHaveValue(DEMO);
    fireEvent.click(within(open).getByRole('button', { name: 'Open' }));
    await waitFor(() => {
      expect(muteButton('Wash')).toHaveAttribute('aria-pressed', 'true');
    });
    expect(h.services.store.getState().status.engine?.project).toBe(DEMO);
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('rejects relative and ~ paths before asking the engine', async () => {
    const h = renderShell({ path: '/perform' });
    await h.connect();
    act(() => {
      h.services.ui.getState().openDialog('project.open');
    });
    const open = await screen.findByRole('dialog', { name: 'Open project' });
    const field = within(open).getByLabelText('Project path on the engine');
    fireEvent.change(field, { target: { value: '~/Shows/x' } });
    expect(field).toHaveAttribute('aria-invalid', 'true');
    expect(within(open).getByText(/does not expand “~”/)).toBeInTheDocument();
    expect(within(open).getByRole('button', { name: 'Open' })).toHaveAttribute('aria-disabled', 'true');
    fireEvent.change(field, { target: { value: 'Shows/x' } });
    expect(within(open).getByText(/absolute/)).toBeInTheDocument();
    fireEvent.change(field, { target: { value: 'C:\\Shows\\x' } });
    expect(field).toHaveAttribute('aria-invalid', 'false');
    expect(h.m1a.engine.allReceived('project.open')).toHaveLength(0);
  });

  it('shows the engine refusal inline when a project cannot be opened', async () => {
    const h = renderShell({ path: '/perform' });
    await h.connect();
    act(() => {
      h.services.ui.getState().openDialog('project.open');
    });
    const open = await screen.findByRole('dialog', { name: 'Open project' });
    fireEvent.change(within(open).getByLabelText('Project path on the engine'), { target: { value: '/nope' } });
    fireEvent.click(within(open).getByRole('button', { name: 'Open' }));
    expect(await within(open).findByRole('alert')).toHaveTextContent(/Open project/);
    expect(h.services.store.getState().status.engine?.project).toBe(DEMO);
  });

  it('saves an untitled document through Save As', async () => {
    const h = renderShell({ path: '/perform', engine: { projectPath: null } });
    await h.connect();
    fireEvent.keyDown(window, { key: 's', ctrlKey: true });
    const dialog = await screen.findByRole('dialog', { name: 'Save project as' });
    expect(h.m1a.engine.allReceived('project.save')).toHaveLength(0);
    fireEvent.change(within(dialog).getByLabelText('New project path on the engine'), {
      target: { value: '/shows/Untitled Show' },
    });
    fireEvent.click(within(dialog).getByRole('button', { name: 'Save' }));
    await waitFor(() => {
      expect(h.services.store.getState().status.engine?.project).toBe('/shows/Untitled Show');
    });
    expect(h.m1a.engine.files.has('/shows/Untitled Show')).toBe(true);
  });

  it('offers Save As when the open project is read-only (locked by another engine)', async () => {
    const h = renderShell({
      path: '/perform',
      engine: { projects: { '/shows/Locked': { name: 'Locked', doc: demoDocument('Locked'), locked: true } } },
    });
    await h.connect();
    act(() => {
      h.services.ui.getState().openDialog('project.open');
    });
    const open = await screen.findByRole('dialog', { name: 'Open project' });
    fireEvent.change(within(open).getByLabelText('Project path on the engine'), { target: { value: '/shows/Locked' } });
    fireEvent.click(within(open).getByRole('button', { name: 'Open' }));
    expect(await screen.findByText(/open read-only/)).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.queryByRole('dialog', { name: 'Open project' })).toBeNull();
    });
    fireEvent.keyDown(window, { key: 's', ctrlKey: true });
    expect(await screen.findByRole('dialog', { name: 'Save project as' })).toBeInTheDocument();
    expect(h.m1a.engine.allReceived('project.save')).toHaveLength(1);
  });

  it('asks how to recover when the opened project has a newer autosave', async () => {
    const autosave = demoDocument('Crashed');
    (autosave['mixer'] as { master: { intensity: number } }).master.intensity = 0.25;
    const h = renderShell({
      path: '/perform',
      engine: { projects: { '/shows/Crashed': { name: 'Crashed', doc: demoDocument('Crashed'), autosave } } },
    });
    await h.connect();
    act(() => {
      h.services.ui.getState().openDialog('project.open');
    });
    const open = await screen.findByRole('dialog', { name: 'Open project' });
    fireEvent.change(within(open).getByLabelText('Project path on the engine'), {
      target: { value: '/shows/Crashed' },
    });
    fireEvent.click(within(open).getByRole('button', { name: 'Open' }));
    const recover = await screen.findByRole('dialog', { name: 'Recover project' });
    fireEvent.click(within(recover).getByRole('button', { name: 'Continue' }));
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/master/intensity')).toBe(0.25);
    });
    expect(h.m1a.engine.allReceived('project.recover').at(-1)?.params).toEqual({ choice: 'recover' });
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).toBeNull();
    });
    expect(h.services.store.getState().status.engine?.dirty).toBe(true);
  });
});
