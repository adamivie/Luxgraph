/**
 * `DesktopHost` over Tauri 2 IPC (`@tauri-apps/api/core` `invoke`,
 * `@tauri-apps/api/event` `listen`). Every payload is narrowed (untrusted
 * JSON, snake_case → camelCase); the endpoint token is kept only in the
 * returned object (never logged, stored or put in a URL, 01 §15.1).
 *
 * Owner: desktop agent.
 */

import { invoke, isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

import { PairingError } from '@/net';
import {
  type DesktopEndpoint,
  DesktopError,
  type DesktopHost,
  type DesktopMenuState,
  type QuitChoice,
  type SidecarStatus,
  type Unsubscribe,
} from '@/shell';

import { DESKTOP_EVENTS } from './events';
import {
  describeShellError,
  parseEndpoint,
  parseMenuCommand,
  parseNoticeStatus,
  parseQuitRequested,
  parseStatus,
} from './parse';

/** The two IPC primitives the host needs (tests inject fakes). */
export interface TauriIpc {
  readonly invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
  /** Resolves to the unlisten function once the shell registered the listener. */
  readonly listen: (event: string, handler: (payload: unknown) => void) => Promise<() => void>;
  /** `globalThis.__LUX_STUDIO_SMOKE__` (set by the shell's smoke plugin). */
  readonly smokeMode: boolean;
}

function smokeFlag(): boolean {
  return (globalThis as { __LUX_STUDIO_SMOKE__?: unknown }).__LUX_STUDIO_SMOKE__ === true;
}

export const tauriIpc: TauriIpc = {
  invoke: (cmd, args) => invoke<unknown>(cmd, args),
  listen: (event, handler) =>
    listen<unknown>(event, (e) => {
      handler(e.payload);
    }),
  get smokeMode() {
    return smokeFlag();
  },
};

/** `true` inside the Tauri webview (`isTauri()` from `@tauri-apps/api/core`). */
export function inDesktopShell(): boolean {
  return isTauri();
}

const PAIR_REASONS: ReadonlySet<string> = new Set([
  'invalid_code',
  'rejected',
  'locked_out',
  'network',
  'bad_response',
]);

function pairReason(kind: string): PairingError['reason'] {
  return PAIR_REASONS.has(kind) ? (kind as PairingError['reason']) : 'network';
}

/**
 * Subscribes to a shell event. The returned unsubscribe works before the
 * shell confirmed the listener (it unlistens once it does).
 */
function subscribe(ipc: TauriIpc, event: string, handler: (payload: unknown) => void): Unsubscribe {
  let active = true;
  let unlisten: (() => void) | null = null;
  ipc
    .listen(event, (payload) => {
      if (active) handler(payload);
    })
    .then(
      (un) => {
        if (active) unlisten = un;
        else un();
      },
      (err: unknown) => {
        console.warn(`desktop shell: listening to ${event} failed`, describeShellError(err).message);
      },
    );
  return () => {
    active = false;
    unlisten?.();
    unlisten = null;
  };
}

/** The page's one listener for sidecar status events (see `sidecarChannel`). */
interface SidecarChannel {
  /** Settles once the shell registered the listener. */
  listening: Promise<void>;
  /** Status events received so far. */
  seq: number;
  last: SidecarStatus | null;
  readonly subs: Set<(s: SidecarStatus) => void>;
}

export function createTauriDesktopHost(ipc: TauriIpc = tauriIpc): DesktopHost {
  const call = async (cmd: string, args?: Record<string, unknown>): Promise<unknown> => {
    try {
      return await ipc.invoke(cmd, args);
    } catch (err) {
      const { kind, message } = describeShellError(err);
      throw new DesktopError(kind, message);
    }
  };

  /**
   * One listener for the sidecar status events, registered on first use and kept for the
   * page's life. `listen` registers asynchronously: a `status()` read that the shell answers
   * before the listener exists, followed by a transition (say `attached`) emitted in between,
   * would lose that transition for good (the window then never connects to its engine).
   * `status()` therefore waits for `listening`, and `seq` / `last` let it prefer an event
   * that arrived while its read was in flight.
   */
  let sidecar: SidecarChannel | null = null;
  const sidecarChannel = (): SidecarChannel => {
    if (sidecar !== null) return sidecar;
    const ch: SidecarChannel = { listening: Promise.resolve(), seq: 0, last: null, subs: new Set() };
    ch.listening = ipc
      .listen(DESKTOP_EVENTS.sidecar, (payload) => {
        const s = parseNoticeStatus(payload);
        if (s === null) return;
        ch.seq += 1;
        ch.last = s;
        for (const cb of [...ch.subs]) cb(s);
      })
      .then(
        () => undefined,
        (err: unknown) => {
          console.warn(`desktop shell: listening to ${DESKTOP_EVENTS.sidecar} failed`, describeShellError(err).message);
        },
      );
    sidecar = ch;
    return ch;
  };

  return {
    endpoint: async (): Promise<DesktopEndpoint> => {
      const ep = parseEndpoint(await call('engine_endpoint'));
      if (ep === null) throw new DesktopError('bad_reply', 'The desktop shell sent an invalid engine endpoint.');
      return ep;
    },
    status: async (): Promise<SidecarStatus> => {
      // Read only once the shell delivers status events to this page: a transition after the
      // read then arrives as an event, and one that raced the reply wins over it.
      const ch = sidecarChannel();
      await ch.listening;
      const seen = ch.seq;
      const s = parseStatus(await call('engine_status'));
      if (s === null) throw new DesktopError('bad_reply', 'The desktop shell sent an invalid engine status.');
      return ch.seq !== seen && ch.last !== null ? ch.last : s;
    },
    onStatus: (cb) => {
      const ch = sidecarChannel();
      ch.subs.add(cb);
      return () => {
        ch.subs.delete(cb);
      };
    },
    restart: async (safeMode) => {
      await call('engine_restart', { safeMode });
    },
    stopEngine: async () => {
      await call('engine_stop');
    },
    logsTail: async (lines) => {
      const text = await call('engine_logs_tail', { lines: Math.max(0, Math.min(5000, Math.floor(lines))) });
      return typeof text === 'string' ? text : '';
    },
    connectRemote: async (url) => {
      await call('engine_connect_remote', { url });
    },
    pair: async (url, code, deviceName) => {
      let token: unknown;
      try {
        token = await ipc.invoke('engine_pair', { url, code, deviceName });
      } catch (err) {
        const { kind, message } = describeShellError(err);
        throw new PairingError(pairReason(kind), message);
      }
      if (typeof token !== 'string' || token === '')
        throw new PairingError('bad_response', 'The engine reply has no token.');
      return token;
    },
    onMenuCommand: (cb) =>
      subscribe(ipc, DESKTOP_EVENTS.menuCommand, (payload) => {
        const id = parseMenuCommand(payload);
        if (id !== null) cb(id);
      }),
    syncMenu: (state: DesktopMenuState) => {
      call('menu_sync', { state }).catch((err: unknown) => {
        console.warn('desktop shell: menu update failed', err instanceof Error ? err.message : err);
      });
    },
    onQuitRequested: (cb) =>
      subscribe(ipc, DESKTOP_EVENTS.quitRequested, (payload) => {
        const spawnedByUs = parseQuitRequested(payload);
        if (spawnedByUs !== null) cb(spawnedByUs);
      }),
    answerQuit: async (choice: QuitChoice) => {
      await call('quit_decision', { choice });
    },
    deviceName: async () => {
      try {
        const name = await ipc.invoke('device_name');
        return typeof name === 'string' && name.trim() !== '' ? name.trim() : null;
      } catch (err) {
        console.warn('desktop shell: no computer name', describeShellError(err).message);
        return null;
      }
    },
    smokeMode: ipc.smokeMode,
    reportSmoke: async (ok, detail) => {
      await call('smoke_report', { ok, detail });
    },
  };
}
