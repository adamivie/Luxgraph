/**
 * Declarative subscriptions (07 §4.2): views acquire the topics they need
 * (refcounted); the manager holds the desired set and re-establishes it after
 * every (re)connect that lost the server session.
 */

import { stableStringify } from './emitter';
import { isRecord } from './protocol';

export interface SubSpec {
  readonly topic: string;
  readonly filter?: unknown;
  readonly rate_hz?: number;
}

export type RpcCall = (method: string, params: unknown) => Promise<unknown>;

interface Entry {
  readonly spec: SubSpec;
  refs: number;
  /** Server subscription id while established. */
  serverId: string | number | null;
  /** Bumped per establish attempt so a stale `sub.add` reply can be detected. */
  generation: number;
}

export class SubscriptionManager {
  private readonly entries = new Map<string, Entry>();
  private connected = false;
  private generation = 0;
  private readonly call: RpcCall;
  private readonly onError: (spec: SubSpec, err: unknown) => void;

  constructor(call: RpcCall, onError: (spec: SubSpec, err: unknown) => void) {
    this.call = call;
    this.onError = onError;
  }

  /** Declares interest in a topic; returns the release function (idempotent). */
  acquire(spec: SubSpec): () => void {
    const key = stableStringify(spec);
    let e = this.entries.get(key);
    if (e === undefined) {
      e = { spec, refs: 0, serverId: null, generation: 0 };
      this.entries.set(key, e);
    }
    e.refs++;
    if (e.refs === 1 && this.connected) void this.add(key, e);
    let released = false;
    return () => {
      if (released) return;
      released = true;
      this.release(key);
    };
  }

  /** Desired topics (for diagnostics and tests). */
  desired(): SubSpec[] {
    return [...this.entries.values()].map((e) => e.spec);
  }

  /** Server ids currently established, by key. */
  established(): number {
    let n = 0;
    for (const e of this.entries.values()) if (e.serverId !== null) n++;
    return n;
  }

  /** (Re)subscribes everything after a new server session. Resolves when all `sub.add`s settled. */
  async establishAll(): Promise<void> {
    this.connected = true;
    this.generation++;
    await Promise.all([...this.entries].map(([key, e]) => this.add(key, e)));
  }

  /** The server kept the session (resume ok): subscriptions are still live server-side. */
  resumed(): void {
    this.connected = true;
  }

  /** Connection lost. Server ids stay valid only if the session is resumed. */
  disconnected(): void {
    this.connected = false;
  }

  /** The server session is gone (resync_required / new connection): forget server ids. */
  sessionLost(): void {
    for (const e of this.entries.values()) e.serverId = null;
  }

  private async add(key: string, e: Entry): Promise<void> {
    const gen = ++e.generation;
    const sessionGen = this.generation;
    try {
      const res = await this.call('sub.add', { ...e.spec });
      const sub = isRecord(res) ? res['sub'] : undefined;
      const id = typeof sub === 'string' || typeof sub === 'number' ? sub : null;
      if (this.entries.get(key) !== e || e.refs === 0) {
        // Released while the add was in flight.
        if (id !== null) void this.call('sub.remove', { sub: id }).catch(() => undefined);
        return;
      }
      if (gen === e.generation && sessionGen === this.generation) e.serverId = id;
    } catch (err) {
      if (this.connected) this.onError(e.spec, err);
    }
  }

  private release(key: string): void {
    const e = this.entries.get(key);
    if (e === undefined) return;
    e.refs--;
    if (e.refs > 0) return;
    this.entries.delete(key);
    if (e.serverId !== null && this.connected) {
      void this.call('sub.remove', { sub: e.serverId }).catch((err: unknown) => {
        this.onError(e.spec, err);
      });
    }
  }
}
