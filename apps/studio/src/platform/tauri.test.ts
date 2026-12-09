import { describe, expect, it, vi } from 'vitest';

import { PairingError } from '@/net';
import { DesktopError, type SidecarStatus } from '@/shell';

import { DESKTOP_EVENTS } from './events';
import { describeShellError, parseEndpoint, parseNoticeStatus, parseStatus } from './parse';
import { createTauriDesktopHost, type TauriIpc } from './tauri';

/** Statuses exactly as `serde_json` writes `lux_sidecar::StatusView`. */
const RUST_STATUSES: readonly [unknown, SidecarStatus][] = [
  [{ state: 'probing' }, { state: 'probing' }],
  [
    { state: 'spawning', attempt: 1, safe_mode: true },
    { state: 'spawning', attempt: 1, safeMode: true },
  ],
  [
    {
      state: 'attached',
      url: 'ws://127.0.0.1:41234/ws',
      pid: 77,
      spawned_by_us: true,
      project: '/home/me/Show',
      safe_mode: false,
    },
    {
      state: 'attached',
      url: 'ws://127.0.0.1:41234/ws',
      pid: 77,
      spawnedByUs: true,
      project: '/home/me/Show',
      safeMode: false,
    },
  ],
  [
    { state: 'attached', url: 'ws://[::1]:7700/ws', pid: 5, spawned_by_us: false, project: null, safe_mode: true },
    { state: 'attached', url: 'ws://[::1]:7700/ws', pid: 5, spawnedByUs: false, project: null, safeMode: true },
  ],
  [
    { state: 'restarting', attempt: 2, max: 3, in_ms: 2000 },
    { state: 'restarting', attempt: 2, max: 3, inMs: 2000 },
  ],
  [
    { state: 'stopped', code: null },
    { state: 'stopped', code: null },
  ],
  [
    { state: 'stopped', code: 0 },
    { state: 'stopped', code: 0 },
  ],
  [
    { state: 'failed', error: { kind: 'crash_loop', message: 'the engine crashed 3 times in 60 s' } },
    { state: 'failed', error: { kind: 'crash_loop', message: 'the engine crashed 3 times in 60 s' } },
  ],
  [
    { state: 'external', url: 'ws://foh:7700/ws' },
    { state: 'external', url: 'ws://foh:7700/ws' },
  ],
];

/** Tauri rejects `invoke` with the command's serialized error value, which is not an `Error`. */
const shellReject = (value: unknown): Promise<never> =>
  Promise.resolve().then(() => {
    throw value;
  });

function fakeIpc(replies: Record<string, (args: Record<string, unknown> | undefined) => unknown> = {}) {
  const invoked: { cmd: string; args: Record<string, unknown> | undefined }[] = [];
  const handlers = new Map<string, Set<(p: unknown) => void>>();
  let resolveListen: (() => void)[] = [];
  let deferListen = false;
  const unlistened: string[] = [];
  const ipc: TauriIpc = {
    smokeMode: false,
    invoke: (cmd, args) => {
      invoked.push({ cmd, args });
      const reply = replies[cmd];
      if (reply === undefined) return Promise.resolve(null);
      try {
        return Promise.resolve(reply(args));
      } catch (err) {
        return shellReject(err);
      }
    },
    listen: (event, handler) => {
      const set = handlers.get(event) ?? new Set();
      handlers.set(event, set);
      set.add(handler);
      const un = () => {
        unlistened.push(event);
        set.delete(handler);
      };
      if (!deferListen) return Promise.resolve(un);
      return new Promise((resolve) => {
        resolveListen.push(() => {
          resolve(un);
        });
      });
    },
  };
  return {
    ipc,
    invoked,
    unlistened,
    emit: (event: string, payload: unknown) => {
      for (const h of [...(handlers.get(event) ?? [])]) h(payload);
    },
    defer: () => {
      deferListen = true;
    },
    flushListen: () => {
      for (const r of resolveListen) r();
      resolveListen = [];
    },
  };
}

describe('IPC payload parsing', () => {
  it('maps every Rust status to the camelCase SidecarStatus', () => {
    for (const [rust, ts] of RUST_STATUSES) expect(parseStatus(rust)).toEqual(ts);
  });

  it('rejects unknown or malformed statuses', () => {
    for (const bad of [
      null,
      'attached',
      { state: 'nope' },
      { state: 'spawning', attempt: '1', safe_mode: false },
      { state: 'attached', url: 'ws://x/ws', pid: 1, spawned_by_us: true, project: 3, safe_mode: false },
      { state: 'stopped', code: 'x' },
      { state: 'failed', error: { kind: 'boom', message: 'x' } },
      { state: 'restarting', attempt: 1, max: 3 },
    ])
      expect(parseStatus(bad)).toBeNull();
  });

  it('reads the status out of a SidecarNotice', () => {
    expect(parseNoticeStatus({ event: { type: 'safe_mode' }, status: { state: 'probing' } })).toEqual({
      state: 'probing',
    });
    expect(parseNoticeStatus({ event: null })).toBeNull();
  });

  it('accepts only complete endpoints', () => {
    expect(parseEndpoint({ url: 'ws://127.0.0.1:1/ws', token: 't', spawnedByUs: true })).toEqual({
      url: 'ws://127.0.0.1:1/ws',
      token: 't',
      spawnedByUs: true,
    });
    expect(parseEndpoint({ url: 'ws://127.0.0.1:1/ws', token: '', spawnedByUs: true })).toBeNull();
    expect(parseEndpoint({ url: 'ws://127.0.0.1:1/ws', spawnedByUs: true })).toBeNull();
  });

  it('describes shell errors of every shape', () => {
    expect(describeShellError('bad url')).toEqual({ kind: 'shell', message: 'bad url' });
    expect(describeShellError({ kind: 'io', message: 'disk' })).toEqual({ kind: 'io', message: 'disk' });
    expect(describeShellError({ reason: 'locked_out', message: 'wait' })).toEqual({
      kind: 'locked_out',
      message: 'wait',
    });
    expect(describeShellError({ state: 'spawning', attempt: 0, safe_mode: false })).toEqual({
      kind: 'not_attached:spawning',
      message: 'Starting the engine.',
    });
    expect(describeShellError(42).kind).toBe('shell');
  });
});

describe('createTauriDesktopHost', () => {
  it('invokes the shell commands with camelCase arguments', async () => {
    const f = fakeIpc({ engine_logs_tail: () => 'a\nb' });
    const host = createTauriDesktopHost(f.ipc);
    await host.restart(true);
    await host.stopEngine();
    expect(await host.logsTail(99_999)).toBe('a\nb');
    await host.connectRemote('ws://foh:7700/ws');
    await host.answerQuit('asking');
    host.syncMenu({ canUndo: true, canRedo: false, connected: true, showMode: false });
    await host.reportSmoke(true, 'ok');
    expect(f.invoked).toEqual([
      { cmd: 'engine_restart', args: { safeMode: true } },
      { cmd: 'engine_stop', args: undefined },
      { cmd: 'engine_logs_tail', args: { lines: 5000 } },
      { cmd: 'engine_connect_remote', args: { url: 'ws://foh:7700/ws' } },
      { cmd: 'quit_decision', args: { choice: 'asking' } },
      { cmd: 'menu_sync', args: { state: { canUndo: true, canRedo: false, connected: true, showMode: false } } },
      { cmd: 'smoke_report', args: { ok: true, detail: 'ok' } },
    ]);
  });

  it('asks the shell for the computer name, and answers null when it cannot tell', async () => {
    const named = createTauriDesktopHost(fakeIpc({ device_name: () => '  FOH-Mac ' }).ipc);
    expect(await named.deviceName()).toBe('FOH-Mac');
    expect(await createTauriDesktopHost(fakeIpc({ device_name: () => null }).ipc).deviceName()).toBeNull();
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
    const failing = createTauriDesktopHost(
      fakeIpc({
        device_name: () => {
          throw new Error('command device_name not allowed');
        },
      }).ipc,
    );
    expect(await failing.deviceName()).toBeNull();
    expect(warn).toHaveBeenCalledOnce();
    warn.mockRestore();
  });

  it('returns the endpoint, and the status as a DesktopError when not attached', async () => {
    let attached = false;
    const f = fakeIpc();
    // Tauri rejects with the serialized error value (here the status), not an Error.
    const host = createTauriDesktopHost({
      ...f.ipc,
      invoke: () =>
        attached
          ? Promise.resolve({ url: 'ws://127.0.0.1:7/ws', token: 'tok', spawnedByUs: true })
          : shellReject({ state: 'restarting', attempt: 1, max: 3, in_ms: 500 }),
    });
    const err = await host.endpoint().catch((e: unknown) => e);
    expect(err).toBeInstanceOf(DesktopError);
    expect((err as DesktopError).kind).toBe('not_attached:restarting');
    expect((err as DesktopError).message).toBe('The engine stopped unexpectedly. Restart 1 of 3.');
    attached = true;
    expect(await host.endpoint()).toEqual({ url: 'ws://127.0.0.1:7/ws', token: 'tok', spawnedByUs: true });
  });

  it('turns pairing refusals into PairingErrors', async () => {
    const f = fakeIpc();
    const host = createTauriDesktopHost({
      ...f.ipc,
      invoke: (cmd) =>
        cmd === 'engine_pair'
          ? shellReject({ reason: 'locked_out', message: 'Too many attempts.' })
          : Promise.resolve(null),
    });
    const err = await host.pair('ws://foh:7700/ws', '123456', 'Studio').catch((e: unknown) => e);
    expect(err).toBeInstanceOf(PairingError);
    expect((err as PairingError).reason).toBe('locked_out');

    const ok = createTauriDesktopHost({ ...f.ipc, invoke: () => Promise.resolve('device-token') });
    expect(await ok.pair('ws://foh:7700/ws', '123456', 'Studio')).toBe('device-token');
    const unsupported = createTauriDesktopHost({
      ...f.ipc,
      invoke: () => shellReject({ reason: 'unsupported', message: 'no TLS' }),
    });
    const e2 = await unsupported.pair('wss://foh/ws', '123456', 'Studio').catch((e: unknown) => e);
    expect((e2 as PairingError).reason).toBe('network');
    expect((e2 as PairingError).message).toBe('no TLS');
  });

  it('delivers parsed events and drops malformed ones', () => {
    const f = fakeIpc();
    const host = createTauriDesktopHost(f.ipc);
    const statuses: SidecarStatus[] = [];
    const menus: string[] = [];
    const quits: boolean[] = [];
    host.onStatus((s) => statuses.push(s));
    host.onMenuCommand((id) => menus.push(id));
    host.onQuitRequested((b) => quits.push(b));
    f.emit(DESKTOP_EVENTS.sidecar, { event: { type: 'attached' }, status: { state: 'probing' } });
    f.emit(DESKTOP_EVENTS.sidecar, { status: { state: 'garbage' } });
    f.emit(DESKTOP_EVENTS.menuCommand, { id: 'edit.undo' });
    f.emit(DESKTOP_EVENTS.menuCommand, { id: '' });
    f.emit(DESKTOP_EVENTS.quitRequested, { spawnedByUs: true });
    f.emit(DESKTOP_EVENTS.quitRequested, { spawned_by_us: true });
    expect(statuses).toEqual([{ state: 'probing' }]);
    expect(menus).toEqual(['edit.undo']);
    expect(quits).toEqual([true]);
  });

  it('waits for the status listener before reading, and prefers an event that raced the reply', async () => {
    let answer: (v: unknown) => void = () => undefined;
    const f = fakeIpc();
    f.defer();
    const host = createTauriDesktopHost({
      ...f.ipc,
      invoke: (cmd, args) =>
        cmd === 'engine_status'
          ? new Promise((resolve) => {
              f.invoked.push({ cmd, args });
              answer = resolve;
            })
          : f.ipc.invoke(cmd, args),
    });
    const events: SidecarStatus[] = [];
    host.onStatus((s) => events.push(s));
    const read = host.status();
    await Promise.resolve();
    // The listener is not registered yet, so nothing is read: a transition emitted now would
    // reach neither the reply nor a listener.
    expect(f.invoked.filter((c) => c.cmd === 'engine_status')).toHaveLength(0);
    f.flushListen();
    for (let i = 0; i < 5; i += 1) await Promise.resolve();
    expect(f.invoked.filter((c) => c.cmd === 'engine_status')).toHaveLength(1);
    // The shell read `probing`, then attached and emitted the event before the reply landed.
    const attached = {
      state: 'attached',
      url: 'ws://127.0.0.1:7/ws',
      pid: 9,
      spawned_by_us: true,
      project: null,
      safe_mode: false,
    };
    f.emit(DESKTOP_EVENTS.sidecar, { event: { type: 'attached' }, status: attached });
    answer({ state: 'probing' });
    expect((await read).state).toBe('attached');
    expect(events.map((e) => e.state)).toEqual(['attached']);
    // With no event in flight the reply is returned as is.
    const again = host.status();
    for (let i = 0; i < 5; i += 1) await Promise.resolve();
    answer({ state: 'stopped', code: 0 });
    expect((await again).state).toBe('stopped');
  });

  it('unsubscribes even before the shell confirmed the listener', async () => {
    const f = fakeIpc();
    f.defer();
    const host = createTauriDesktopHost(f.ipc);
    const seen = vi.fn();
    const off = host.onMenuCommand(seen);
    off();
    f.emit(DESKTOP_EVENTS.menuCommand, { id: 'edit.undo' });
    expect(seen).not.toHaveBeenCalled();
    f.flushListen();
    await Promise.resolve();
    await Promise.resolve();
    expect(f.unlistened).toEqual([DESKTOP_EVENTS.menuCommand]);
  });
});
