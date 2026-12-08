import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { DESKTOP_URL, renderDesktopShell } from '../../../tests/unit/support/desktopHarness';
import { attached } from '../../../tests/unit/support/fakeDesktopHost';

async function live(h: ReturnType<typeof renderDesktopShell>): Promise<void> {
  await waitFor(() => {
    const s = h.services.store.getState();
    if (s.conn.state.kind !== 'live' || s.doc.rev === null || s.status.engine === null) throw new Error('not live');
  });
}

/** The restarted engine listens on a new port (`--port 0`). */
const RESTARTED_URL = 'ws://127.0.0.1:7711/ws';

const chip = () => within(screen.getByTestId('engine-sidecar-chip')).getByRole('button');

describe('desktop shell', () => {
  it('shows the engine starting, then connects to the shell’s engine with its owner token', async () => {
    const h = renderDesktopShell({ status: { state: 'spawning', attempt: 0, safeMode: false } });
    expect(await screen.findByRole('heading', { name: 'Starting LuxGraph' })).toBeInTheDocument();
    expect(screen.getByTestId('desktop-engine-screen')).toHaveTextContent('Starting the engine.');
    expect(screen.queryByRole('heading', { name: 'Connect to an engine' })).toBeNull();
    expect(chip()).toHaveTextContent('Engine: starting');

    act(() => {
      h.host.setStatus(attached(DESKTOP_URL));
    });
    await live(h);
    expect(await screen.findByRole('group', { name: 'Mixer' })).toBeInTheDocument();
    expect(h.services.host.getSnapshot().url).toBe(DESKTOP_URL);
    expect(h.host.calls.some((c) => c.cmd === 'engine_endpoint')).toBe(true);
    // The desktop identifies itself as the desktop Studio.
    expect(h.m1a.engine.allReceived('session.hello').at(-1)?.params).toMatchObject({
      client: { kind: 'studio' },
      auth: { token: 'test-token' },
    });
    expect(chip()).toHaveTextContent('Engine: running');
  });

  it('chip popover: process facts, restart, safe mode and the engine log', async () => {
    const h = renderDesktopShell({ status: attached(DESKTOP_URL) });
    await live(h);
    fireEvent.click(chip());
    const pop = await screen.findByRole('dialog', { name: 'Engine' });
    expect(pop).toHaveTextContent('4242');
    expect(pop).toHaveTextContent('/shows/Demo Show');
    fireEvent.click(within(pop).getByRole('button', { name: 'Restart' }));
    fireEvent.click(within(pop).getByRole('button', { name: 'Restart in safe mode' }));
    expect(h.host.calls.filter((c) => c.cmd === 'engine_restart').map((c) => c.args)).toEqual([
      { safeMode: false },
      { safeMode: true },
    ]);
    fireEvent.click(within(pop).getByRole('button', { name: 'Show engine log' }));
    expect(await within(pop).findByLabelText('Engine log')).toHaveTextContent('listening on 127.0.0.1:7700');
    expect(within(pop).getByRole('button', { name: 'Hide engine log' })).toHaveAttribute('aria-expanded', 'true');
  });

  it('counts a restart down and explains a failure with the log', async () => {
    const h = renderDesktopShell({ status: attached(DESKTOP_URL) });
    await live(h);
    act(() => {
      h.host.setStatus({ state: 'restarting', attempt: 2, max: 3, inMs: 2000 });
    });
    expect(chip()).toHaveTextContent('Engine: restarting 2/3 in 2 s');
    act(() => {
      h.host.setStatus({
        state: 'failed',
        error: { kind: 'crash_loop', message: 'the engine crashed 3 times in 60 s' },
      });
    });
    expect(chip()).toHaveTextContent('Engine: failed');
    expect(chip()).toHaveAttribute('data-state', 'error');
    fireEvent.click(chip());
    const pop = await screen.findByRole('dialog', { name: 'Engine' });
    expect(pop).toHaveTextContent('The engine could not run: the engine crashed 3 times in 60 s.');
    expect(pop).toHaveTextContent('Restart in safe mode, and check the engine log below.');
    // A failure opens with its log.
    expect(await within(pop).findByLabelText('Engine log')).toHaveTextContent('engine started');
  });

  it('a failed start offers start, safe mode, the log and a remote engine', async () => {
    const h = renderDesktopShell({
      status: { state: 'failed', error: { kind: 'project_locked', message: 'the project is open in another engine' } },
    });
    expect(await screen.findByRole('heading', { name: 'The engine is not running' })).toBeInTheDocument();
    expect(screen.getByText(/Close that engine, or open a different project/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Start in safe mode' }));
    expect(h.host.calls.at(-1)).toEqual({ cmd: 'engine_restart', args: { safeMode: true } });
    fireEvent.click(screen.getByRole('button', { name: 'Show engine log' }));
    expect(await screen.findByLabelText('Engine log')).toHaveTextContent('engine started');
    fireEvent.click(screen.getByRole('button', { name: 'Connect to another engine…' }));
    expect(screen.getByLabelText('Engine address')).toBeInTheDocument();
  });

  it('runs native menu commands and keeps the menu state in step', async () => {
    const h = renderDesktopShell({ status: attached(DESKTOP_URL), path: '/perform' });
    expect(h.host.menuStates[0]).toEqual({ canUndo: false, canRedo: false, connected: false, showMode: false });
    await live(h);
    await waitFor(() => {
      expect(h.host.menuStates.at(-1)).toMatchObject({ connected: true });
    });
    act(() => {
      h.host.fireMenu('mode.output');
    });
    await waitFor(() => {
      expect(h.history.getPath()).toBe('/output');
    });
    act(() => {
      h.host.fireMenu('mode.show');
    });
    await waitFor(() => {
      expect(h.host.menuStates.at(-1)).toMatchObject({ showMode: true });
    });
    // Repeated identical states are not pushed again.
    for (let i = 1; i < h.host.menuStates.length; i++)
      expect(h.host.menuStates[i]).not.toEqual(h.host.menuStates[i - 1]);
    act(() => {
      h.host.fireMenu('no.such.command');
      h.host.fireMenu('no.such.command');
    });
    await waitFor(() => {
      expect(h.services.toasts.visible().filter((t) => t.message.includes('no.such.command'))).toHaveLength(1);
    });
  });

  it('quits without asking and stops the engine when nothing is live', async () => {
    const h = renderDesktopShell({ status: attached(DESKTOP_URL) });
    await live(h);
    act(() => {
      h.host.fireQuit();
    });
    await waitFor(() => {
      expect(h.host.answers).toEqual(['stop_engine']);
    });
    expect(h.m1a.engine.allReceived('sys.shutdown')).toHaveLength(1);
    expect(screen.queryByRole('dialog', { name: 'Quit LuxGraph Studio?' })).toBeNull();
  });

  it('asks when outputs are armed: keep is the default, cancel and stop work', async () => {
    const h = renderDesktopShell({ status: attached(DESKTOP_URL) });
    await live(h);
    act(() => {
      h.m1a.setStatus({ armed: true });
    });
    await waitFor(() => {
      expect(h.services.store.getState().status.engine?.armed).toBe(true);
    });
    act(() => {
      h.host.fireQuit();
    });
    const dialog = await screen.findByRole('dialog', { name: 'Quit LuxGraph Studio?' });
    expect(h.host.answers).toEqual(['asking']);
    expect(dialog).toHaveTextContent('Outputs are armed.');
    const keep = within(dialog).getByRole('button', { name: 'Quit Studio, keep show running' });
    expect(keep).toHaveFocus();

    fireEvent.keyDown(dialog, { key: 'Escape' });
    await waitFor(() => {
      expect(screen.queryByRole('dialog', { name: 'Quit LuxGraph Studio?' })).toBeNull();
    });
    expect(h.host.answers).toEqual(['asking', 'cancel']);

    act(() => {
      h.host.fireQuit();
    });
    fireEvent.click(await screen.findByRole('button', { name: 'Stop engine and quit' }));
    await waitFor(() => {
      expect(h.host.answers.at(-1)).toBe('stop_engine');
    });
    expect(h.m1a.engine.allReceived('sys.shutdown')).toHaveLength(1);
  });

  it('keeps the show running when asked to', async () => {
    const h = renderDesktopShell({ status: attached(DESKTOP_URL) });
    await live(h);
    act(() => {
      h.m1a.setStatus({ armed: true });
    });
    await waitFor(() => {
      expect(h.services.store.getState().status.engine?.armed).toBe(true);
    });
    act(() => {
      h.host.fireQuit();
    });
    fireEvent.click(await screen.findByRole('button', { name: 'Quit Studio, keep show running' }));
    await waitFor(() => {
      expect(h.host.answers).toEqual(['asking', 'keep_engine']);
    });
    expect(h.m1a.engine.allReceived('sys.shutdown')).toHaveLength(0);
  });

  it('never stops an engine it did not start', async () => {
    const h = renderDesktopShell({ status: attached(DESKTOP_URL, { spawnedByUs: false }) });
    await live(h);
    act(() => {
      h.host.fireQuit(false);
    });
    await waitFor(() => {
      expect(h.host.answers).toEqual(['keep_engine']);
    });
    expect(h.m1a.engine.allReceived('sys.shutdown')).toHaveLength(0);
  });

  it('reports the launch smoke test once the document is loaded', async () => {
    const h = renderDesktopShell({ status: attached(DESKTOP_URL), smoke: true });
    await live(h);
    await waitFor(() => {
      expect(h.host.calls.filter((c) => c.cmd === 'smoke_report')).toHaveLength(1);
    });
    expect(h.host.calls.find((c) => c.cmd === 'smoke_report')?.args).toMatchObject({ ok: true });
  });

  it('reports a new live session to the smoke test after the shell replaced its engine', async () => {
    const h = renderDesktopShell({ status: attached(DESKTOP_URL), smoke: true });
    await live(h);
    const reports = () => h.host.calls.filter((c) => c.cmd === 'smoke_report');
    await waitFor(() => {
      expect(reports()).toHaveLength(1);
    });
    // The same engine attached again while the session stays up: nothing new to report.
    act(() => {
      h.host.setStatus(attached(DESKTOP_URL));
    });
    // The engine dies; the shell restarts it as a new process and the window reconnects.
    act(() => {
      h.m1a.engine.dropAll();
    });
    await waitFor(() => {
      expect(h.services.store.getState().conn.state.kind).not.toBe('live');
    });
    expect(reports()).toHaveLength(1);
    act(() => {
      h.host.setStatus(attached(RESTARTED_URL, { pid: 4343 }));
    });
    await live(h);
    await waitFor(() => {
      expect(reports()).toHaveLength(2);
    });
    expect(reports()[1]?.args).toMatchObject({ ok: true });
    expect(h.services.host.getSnapshot().url).toBe(RESTARTED_URL);
  });

  it('reports a failed engine to the smoke test', async () => {
    const h = renderDesktopShell({ status: { state: 'spawning', attempt: 0, safeMode: false }, smoke: true });
    act(() => {
      h.host.setStatus({ state: 'failed', error: { kind: 'engine_missing', message: 'missing' } });
    });
    await waitFor(() => {
      expect(h.host.calls.find((c) => c.cmd === 'smoke_report')?.args).toEqual({
        ok: false,
        detail: 'engine failed: engine_missing: missing',
      });
    });
  });
});
