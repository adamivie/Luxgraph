/**
 * An in-memory `DesktopHost` for unit tests: a status the test drives, the
 * calls the Studio made, and the shell events (menu commands, quit requests)
 * the test fires.
 *
 * Owner: desktop agent.
 */

import { type DesktopHost, type DesktopMenuState, type QuitChoice, type SidecarStatus } from '@/shell';

export interface FakeDesktopHost extends DesktopHost {
  readonly calls: { readonly cmd: string; readonly args: unknown }[];
  readonly menuStates: DesktopMenuState[];
  readonly answers: QuitChoice[];
  setStatus(s: SidecarStatus): void;
  fireMenu(id: string): void;
  fireQuit(spawnedByUs?: boolean): void;
  /** Token `endpoint()` hands out. */
  token: string;
  log: string;
  /** What `deviceName()` answers (the computer's name, or null). */
  computerName: string | null;
}

export function attached(
  url: string,
  extra: Partial<Extract<SidecarStatus, { state: 'attached' }>> = {},
): SidecarStatus {
  return {
    state: 'attached',
    url,
    pid: 4242,
    spawnedByUs: true,
    project: '/shows/Demo Show',
    safeMode: false,
    ...extra,
  };
}

export function createFakeDesktopHost(
  initial: SidecarStatus = { state: 'probing' },
  smokeMode = false,
): FakeDesktopHost {
  let status = initial;
  const statusCbs = new Set<(s: SidecarStatus) => void>();
  const menuCbs = new Set<(id: string) => void>();
  const quitCbs = new Set<(spawnedByUs: boolean) => void>();
  const calls: { cmd: string; args: unknown }[] = [];
  const menuStates: DesktopMenuState[] = [];
  const answers: QuitChoice[] = [];

  const host: FakeDesktopHost = {
    calls,
    menuStates,
    answers,
    token: 'test-token',
    log: 'engine started\nlistening on 127.0.0.1:7700',
    computerName: 'FOH-Mac',
    smokeMode,
    setStatus(s) {
      status = s;
      for (const cb of [...statusCbs]) cb(s);
    },
    fireMenu(id) {
      for (const cb of [...menuCbs]) cb(id);
    },
    fireQuit(spawnedByUs = true) {
      for (const cb of [...quitCbs]) cb(spawnedByUs);
    },
    endpoint: () => {
      calls.push({ cmd: 'engine_endpoint', args: null });
      if (status.state !== 'attached') return Promise.reject(new Error('not attached'));
      return Promise.resolve({ url: status.url, token: host.token, spawnedByUs: status.spawnedByUs });
    },
    status: () => Promise.resolve(status),
    onStatus: (cb) => {
      statusCbs.add(cb);
      return () => {
        statusCbs.delete(cb);
      };
    },
    restart: (safeMode) => {
      calls.push({ cmd: 'engine_restart', args: { safeMode } });
      return Promise.resolve();
    },
    stopEngine: () => {
      calls.push({ cmd: 'engine_stop', args: null });
      return Promise.resolve();
    },
    logsTail: (lines) => {
      calls.push({ cmd: 'engine_logs_tail', args: { lines } });
      return Promise.resolve(host.log);
    },
    connectRemote: (url) => {
      calls.push({ cmd: 'engine_connect_remote', args: { url } });
      return Promise.resolve();
    },
    pair: (url, code, deviceName) => {
      calls.push({ cmd: 'engine_pair', args: { url, code, deviceName } });
      return Promise.resolve('device-token');
    },
    onMenuCommand: (cb) => {
      menuCbs.add(cb);
      return () => {
        menuCbs.delete(cb);
      };
    },
    syncMenu: (state) => {
      menuStates.push(state);
    },
    onQuitRequested: (cb) => {
      quitCbs.add(cb);
      return () => {
        quitCbs.delete(cb);
      };
    },
    answerQuit: (choice) => {
      answers.push(choice);
      return Promise.resolve();
    },
    deviceName: () => {
      calls.push({ cmd: 'device_name', args: null });
      return Promise.resolve(host.computerName);
    },
    reportSmoke: (ok, detail) => {
      calls.push({ cmd: 'smoke_report', args: { ok, detail } });
      return Promise.resolve();
    },
  };
  return host;
}
