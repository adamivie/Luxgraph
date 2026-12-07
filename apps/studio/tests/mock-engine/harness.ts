/**
 * Test harness: deterministic timers + an EngineClient wired to a MockEngine
 * through the real net core (in-process port).
 */

import {
  createInProcessPort,
  EngineClient,
  type EngineClientOptions,
  memoryTokenStore,
  type TimerHandle,
  type Timers,
} from '@/net';

import { MockEngine, type MockEngineOptions } from './MockEngine';

interface Scheduled {
  readonly id: number;
  readonly at: number;
  readonly cb: () => void;
}

/** Manual clock: timers fire only from {@link ManualTimers.advance}. */
export class ManualTimers implements Timers {
  private t = 0;
  private nextId = 1;
  private queue: Scheduled[] = [];

  readonly now = (): number => this.t;

  readonly setTimeout = (cb: () => void, ms: number): TimerHandle => {
    const id = this.nextId++;
    this.queue.push({ id, at: this.t + Math.max(0, ms), cb });
    return id;
  };

  readonly clearTimeout = (h: TimerHandle): void => {
    const id = h;
    this.queue = this.queue.filter((s) => s.id !== id);
  };

  get pending(): number {
    return this.queue.length;
  }

  /** Advances time, firing due timers in order and flushing async work after each. */
  async advance(ms: number): Promise<void> {
    const end = this.t + ms;
    for (;;) {
      await flush();
      const due = this.queue.filter((s) => s.at <= end).sort((a, b) => a.at - b.at || a.id - b.id)[0];
      if (due === undefined) break;
      this.queue = this.queue.filter((s) => s !== due);
      this.t = Math.max(this.t, due.at);
      due.cb();
    }
    this.t = end;
    await flush();
  }
}

/** Lets every queued microtask (and the chains they start) run. */
export async function flush(rounds = 3): Promise<void> {
  for (let i = 0; i < rounds; i++) {
    await new Promise<void>((resolve) => {
      setTimeout(resolve, 0);
    });
  }
}

export interface Harness {
  readonly engine: MockEngine;
  readonly client: EngineClient;
  readonly timers: ManualTimers;
  readonly states: string[];
  readonly errors: string[];
  /** The doc rev the "state layer" holds (tests set it). */
  rev: number | null;
}

export function createHarness(
  engineOpts: MockEngineOptions = {},
  clientOpts: Partial<Omit<EngineClientOptions, 'transport' | 'docRev' | 'timers'>> = {},
  /** Where the client reads the held doc rev (default: tracked from snapshots/patches here). */
  docRev?: () => number | null,
): Harness {
  const timers = new ManualTimers();
  const engine = new MockEngine({ now: timers.now, ...engineOpts });
  const transport = createInProcessPort(engine.socketFactory);
  const h: { -readonly [K in keyof Harness]: Harness[K] } = {
    engine,
    timers,
    states: [],
    errors: [],
    rev: null,
    client: undefined as unknown as EngineClient,
  };
  const client = new EngineClient({
    url: 'ws://127.0.0.1:7700/ws',
    transport,
    client: { name: 'studio-test', version: '0.0.0', kind: 'studio-web' },
    authMode: 'token',
    tokens: memoryTokenStore('test-token'),
    random: () => 0.5,
    pingIntervalMs: 60_000,
    ...clientOpts,
    docRev: docRev ?? (() => h.rev),
    timers,
  });
  client.onState((s) => h.states.push(s.kind));
  client.onError((m) => h.errors.push(m));
  client.onSnapshot((e) => {
    h.rev = e.rev;
  });
  client.onNotification((method, params) => {
    if (method !== 'doc.patch' || typeof params !== 'object' || params === null) return;
    const rev = (params as { rev?: unknown }).rev;
    if (typeof rev === 'number' && (h.rev === null || rev > h.rev)) h.rev = rev;
  });
  h.client = client;
  return h;
}
