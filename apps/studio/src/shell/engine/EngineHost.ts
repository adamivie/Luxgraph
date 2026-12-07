/**
 * Owns the engine connection for the window (07 §2.1: each window is an
 * independent client; 07 §2.3 web build). Creates it through a factory (the
 * app passes `createEngineConnection`; tests pass one wired to a mock engine),
 * switches endpoints, and tracks whether the connection has ever been live —
 * before that the shell shows the connection screen, after that connection
 * problems are banners over a still-usable workspace (07 §4.2).
 *
 * Framework-free so React StrictMode's double effects never create two
 * connections; views read it through `useSyncExternalStore`.
 */

import { type EngineConnection } from '@/state';

export interface ConnectionFactoryOptions {
  readonly url: string;
}

export type ConnectionFactory = (opts: ConnectionFactoryOptions) => EngineConnection;

export interface EngineSnapshot {
  readonly connection: EngineConnection | null;
  /** The endpoint of `connection` (or the last one used). */
  readonly url: string | null;
  /** The current connection reached `live` at least once. */
  readonly everLive: boolean;
}

/** Valid engine endpoints are `ws://` or `wss://` URLs. Returns the normalised URL or an error message. */
export function validateEngineUrl(text: string): { readonly url: string } | { readonly error: string } {
  const trimmed = text.trim();
  if (trimmed === '') return { error: 'Enter the engine address, e.g. ws://192.168.1.20:7700/ws.' };
  let candidate = trimmed;
  if (!/^[a-z][a-z0-9+.-]*:\/\//i.test(candidate)) candidate = `ws://${candidate}`;
  let u: URL;
  try {
    u = new URL(candidate);
  } catch {
    return { error: 'That is not a valid address.' };
  }
  if (u.protocol === 'http:') u.protocol = 'ws:';
  else if (u.protocol === 'https:') u.protocol = 'wss:';
  if (u.protocol !== 'ws:' && u.protocol !== 'wss:')
    return { error: 'The engine address must start with ws:// or wss://.' };
  if (u.username !== '' || u.password !== '') return { error: 'Do not put credentials in the address.' };
  if (u.pathname === '/' || u.pathname === '') u.pathname = '/ws';
  u.hash = '';
  return { url: u.toString() };
}

export class EngineHost {
  private snapshot: EngineSnapshot = { connection: null, url: null, everLive: false };
  private readonly listeners = new Set<() => void>();
  private readonly factory: ConnectionFactory;
  private unsubscribeState: (() => void) | null = null;

  constructor(factory: ConnectionFactory) {
    this.factory = factory;
  }

  readonly getSnapshot = (): EngineSnapshot => this.snapshot;

  readonly subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  get connection(): EngineConnection | null {
    return this.snapshot.connection;
  }

  /**
   * Connects to `url`. Reuses the current connection when it already targets
   * `url` (and just retries); otherwise disposes it and creates a new one.
   */
  connect(url: string): EngineConnection {
    const current = this.snapshot.connection;
    if (current !== null && this.snapshot.url === url) {
      const k = current.client.state.kind;
      if (k === 'reconnecting') current.client.retryNow();
      else if (k === 'idle' || k === 'auth_required' || k === 'incompatible') current.client.connect();
      return current;
    }
    this.teardown();
    const connection = this.factory({ url });
    this.unsubscribeState = connection.client.onState((s) => {
      if (s.kind === 'live' && !this.snapshot.everLive && this.snapshot.connection === connection) {
        this.set({ ...this.snapshot, everLive: true });
      }
    });
    this.set({ connection, url, everLive: false });
    connection.client.connect();
    return connection;
  }

  /** Disconnects and forgets the connection (the endpoint is kept for display). */
  disconnect(): void {
    this.teardown();
    this.set({ connection: null, url: this.snapshot.url, everLive: false });
  }

  dispose(): void {
    this.teardown();
    this.listeners.clear();
  }

  private teardown(): void {
    this.unsubscribeState?.();
    this.unsubscribeState = null;
    this.snapshot.connection?.dispose();
  }

  private set(s: EngineSnapshot): void {
    this.snapshot = s;
    for (const l of [...this.listeners]) l();
  }
}
