/**
 * Engine connections inside the desktop shell (07 §2.2):
 *
 * - the shell's own engine (the endpoint `engine_endpoint` reports) uses
 *   `token` auth with the owner token, read from the shell on every attempt —
 *   so a restarted engine (new token, maybe the same port) is picked up by the
 *   ordinary reconnect, and an attempt during a restart waits for it;
 * - any other address is a remote engine: device pairing, with the pairing
 *   request sent by the shell (`engine_pair`; the webview's origin is not the
 *   engine's, so a browser `fetch` would be refused).
 *
 * Owner: desktop agent.
 */

import { type FetchLike, isRecord, PairingError, type TokenStore } from '@/net';
import { createEngineConnection, type EngineConnectionOptions } from '@/state';

import { type ConnectionFactory } from '../engine/EngineHost';
import { type DesktopHost, type SidecarStatus } from './desktopHost';

/** How long a connection attempt waits for the engine to (re)start before giving up. */
export const ATTACH_WAIT_MS = 30_000;

const settling = (s: SidecarStatus): boolean =>
  s.state === 'spawning' || s.state === 'restarting' || s.state === 'probing';

/**
 * The shell's status once it is not starting (attached, stopped, failed, remote), or null
 * after `timeoutMs`. Subscribes before asking, so a change in between is not missed.
 */
function settledStatus(host: DesktopHost, timeoutMs: number): Promise<SidecarStatus | null> {
  return new Promise((resolve) => {
    let done = false;
    const finish = (s: SidecarStatus | null): void => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      off();
      resolve(s);
    };
    const timer = setTimeout(() => {
      finish(null);
    }, timeoutMs);
    const off = host.onStatus((s) => {
      if (!settling(s)) finish(s);
    });
    host.status().then(
      (s) => {
        if (!settling(s)) finish(s);
      },
      () => {
        finish(null);
      },
    );
  });
}

/**
 * The owner token of the shell's engine at `url`, fetched per attempt. Null
 * (the client shows "needs a token") when the shell's engine is stopped,
 * failed or now at another address.
 */
export function desktopTokenStore(host: DesktopHost, url: string, waitMs: number = ATTACH_WAIT_MS): TokenStore {
  const fromShell = async (): Promise<string | null> => {
    const status = await settledStatus(host, waitMs);
    if (status?.state !== 'attached' || status.url !== url) return null;
    const ep = await host.endpoint();
    return ep.url === url ? ep.token : null;
  };
  return {
    load: fromShell,
    // The token belongs to the shell; nothing to keep here.
    save: () => Promise.resolve(),
    clear: () => Promise.resolve(),
  };
}

/**
 * A `fetch` for `pairDevice` that sends `POST …/api/v1/pair` through the
 * shell and turns its answer back into the HTTP reply `pairDevice` expects.
 */
export function pairThroughShell(host: DesktopHost, wsUrl: string): FetchLike {
  return async (_input, init) => {
    const body: unknown = typeof init.body === 'string' ? JSON.parse(init.body) : null;
    const code = isRecord(body) && typeof body['code'] === 'string' ? body['code'] : '';
    const device = isRecord(body) && typeof body['device_name'] === 'string' ? body['device_name'] : '';
    try {
      const token = await host.pair(wsUrl, code, device);
      return new Response(JSON.stringify({ token }), { status: 200 });
    } catch (err) {
      if (!(err instanceof PairingError)) throw err;
      switch (err.reason) {
        case 'locked_out':
          return new Response(null, { status: 429 });
        case 'rejected':
        case 'invalid_code':
          return new Response(null, { status: 403 });
        case 'bad_response':
          return new Response('{}', { status: 200 });
        case 'network':
          throw err;
      }
    }
  };
}

export interface DesktopConnectionOptions {
  readonly host: DesktopHost;
  /** The local engine address as last reported by the shell. */
  readonly localUrl: () => string | null;
  readonly deviceName: string;
  /** Pairing-mode token store for remote engines (default: the web build's encrypted IndexedDB store). */
  readonly remoteTokens?: (url: string) => TokenStore;
  /** Extra options (tests: in-process transport, no decoder). */
  readonly extra?: Omit<EngineConnectionOptions, 'url' | 'authMode' | 'tokens' | 'fetch' | 'autoAuth'>;
}

export function createDesktopConnectionFactory(opts: DesktopConnectionOptions): ConnectionFactory {
  return ({ url }) => {
    const client = { kind: 'studio' as const, ...opts.extra?.client };
    if (url === opts.localUrl()) {
      return createEngineConnection({
        ...opts.extra,
        client,
        url,
        authMode: 'token',
        tokens: desktopTokenStore(opts.host, url),
      });
    }
    // A remote engine: tell the shell (the chip shows "Remote"; its own engine keeps running).
    opts.host.connectRemote(url).catch((err: unknown) => {
      console.warn('desktop shell: could not switch to the remote engine', err instanceof Error ? err.message : err);
    });
    return createEngineConnection({
      ...opts.extra,
      client,
      url,
      authMode: 'pairing',
      fetch: pairThroughShell(opts.host, url),
      ...(opts.remoteTokens === undefined ? {} : { tokens: opts.remoteTokens(url) }),
      autoAuth: { pageOrigin: null, launchCode: null, deviceName: opts.deviceName },
    });
  };
}
