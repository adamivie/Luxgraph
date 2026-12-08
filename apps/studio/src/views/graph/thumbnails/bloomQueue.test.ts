import { describe, expect, it } from 'vitest';

import { type EntityId } from '@/model';
import { type StreamSpec } from '@/net';

import { type BloomCompositor, type RgbaImage } from './bloomCompositor';
import { BLOOM_DUTY, BloomQueue, type BloomQueueTimers } from './bloomQueue';
import { encodeTapImage } from './imageFrame';
import { type TapCandidate } from './tapScheduler';
import { TapHub, type TapTransport } from './useNodeTaps';

/** A manual clock with timers that fire only when advanced. */
class FakeClock implements BloomQueueTimers {
  t = 0;
  private seq = 0;
  private readonly due = new Map<number, { readonly at: number; readonly fn: () => void }>();

  readonly now = (): number => this.t;

  readonly setTimeout = (fn: () => void, ms: number): unknown => {
    this.seq += 1;
    this.due.set(this.seq, { at: this.t + Math.max(0, ms), fn });
    return this.seq;
  };

  readonly clearTimeout = (h: unknown): void => {
    this.due.delete(h as number);
  };

  get pendingTimers(): number {
    return this.due.size;
  }

  /** Advances to `to`, firing due timers in order (and letting promise callbacks run). */
  async advanceTo(to: number): Promise<void> {
    for (;;) {
      await flush();
      let next: [number, { readonly at: number; readonly fn: () => void }] | undefined;
      for (const e of this.due) if (e[1].at <= to && (next === undefined || e[1].at < next[1].at)) next = e;
      if (next === undefined) break;
      this.due.delete(next[0]);
      this.t = Math.max(this.t, next[1].at);
      next[1].fn();
    }
    this.t = to;
    await flush();
  }
}

const flush = async (): Promise<void> => {
  for (let i = 0; i < 5; i += 1) await Promise.resolve();
};

/** A job whose synchronous part takes `cost` ms on `clock`, recording `key` when it runs. */
const job = (clock: FakeClock, cost: number, log: string[], key: string) => (): Promise<void> => {
  log.push(key);
  clock.t += cost;
  return Promise.resolve();
};

describe('BloomQueue (thumbnail main-thread budget)', () => {
  it('runs a job at once when idle, then spaces jobs so they take at most BLOOM_DUTY of the time', async () => {
    const clock = new FakeClock();
    const q = new BloomQueue<string>({ now: clock.now, timers: clock });
    const log: string[] = [];
    q.submit('a', job(clock, 10, log, 'a'));
    expect(log).toEqual(['a']);
    q.submit('b', job(clock, 10, log, 'b'));
    await flush();
    // 10 ms of work at a 25 % duty: the next job waits 30 ms after the first ended (t = 10).
    expect(log).toEqual(['a']);
    await clock.advanceTo(39);
    expect(log).toEqual(['a']);
    await clock.advanceTo(40);
    expect(log).toEqual(['a', 'b']);

    // Saturated: 8 nodes submitting 15 frames a second for 2 s of 10 ms blooms.
    const busy = new BloomQueue<string>({ now: clock.now, timers: clock });
    const ran: string[] = [];
    const start = clock.t;
    let work = 0;
    for (let tick = 0; tick < 30; tick += 1) {
      for (let n = 0; n < 8; n += 1)
        busy.submit(`n${String(n)}`, () => {
          ran.push(`n${String(n)}`);
          clock.t += 10;
          work += 10;
          return Promise.resolve();
        });
      await clock.advanceTo(start + (tick + 1) * (1000 / 15));
    }
    const elapsed = clock.t - start;
    expect(work / elapsed).toBeLessThanOrEqual(BLOOM_DUTY + 0.01);
    expect(work / elapsed).toBeGreaterThan(BLOOM_DUTY * 0.8);
    // Round robin: every node got its share (no starvation).
    for (let n = 0; n < 8; n += 1) {
      const k = ran.filter((x) => x === `n${String(n)}`).length;
      expect(k).toBeGreaterThanOrEqual(Math.floor(ran.length / 8) - 1);
    }
  });

  it('keeps one pending job per key (latest wins) in first-come order', async () => {
    const clock = new FakeClock();
    const q = new BloomQueue<string>({ now: clock.now, timers: clock });
    const log: string[] = [];
    q.submit('x', job(clock, 4, log, 'x'));
    q.submit('a', job(clock, 4, log, 'a1'));
    q.submit('b', job(clock, 4, log, 'b1'));
    q.submit('a', job(clock, 4, log, 'a2'));
    expect(q.size).toBe(2);
    await clock.advanceTo(1000);
    expect(log).toEqual(['x', 'a2', 'b1']);
    expect(q.size).toBe(0);
    expect(clock.pendingTimers).toBe(0);
  });

  it('cancels and clears pending jobs, and survives jobs that throw or reject', async () => {
    const clock = new FakeClock();
    const q = new BloomQueue<string>({ now: clock.now, timers: clock });
    const log: string[] = [];
    q.submit('boom', () => {
      clock.t += 2;
      throw new Error('lost context');
    });
    q.submit('a', job(clock, 2, log, 'a'));
    q.submit('b', () => {
      log.push('b');
      clock.t += 2;
      return Promise.reject(new Error('no bitmap'));
    });
    q.submit('c', job(clock, 2, log, 'c'));
    q.cancel('a');
    await clock.advanceTo(1000);
    expect(log).toEqual(['b', 'c']);
    q.submit('d', job(clock, 2, log, 'd'));
    q.submit('e', job(clock, 2, log, 'e'));
    q.clear();
    await clock.advanceTo(2000);
    expect(log).toEqual(['b', 'c', 'd']);
    expect(clock.pendingTimers).toBe(0);
  });

  it('runs one job at a time: an asynchronous job holds the queue until it settles', async () => {
    const clock = new FakeClock();
    const q = new BloomQueue<string>({ now: clock.now, timers: clock });
    const log: string[] = [];
    let release: () => void = () => undefined;
    q.submit('slow', () => {
      log.push('slow');
      return new Promise<void>((r) => {
        release = r;
      });
    });
    q.submit('next', job(clock, 0, log, 'next'));
    await clock.advanceTo(500);
    expect(log).toEqual(['slow']);
    release();
    await clock.advanceTo(501);
    expect(log).toEqual(['slow', 'next']);
  });
});

// TapHub: frames of eight live taps go through the budget, and a closed tap's waiting frame is dropped.

interface FakeStream {
  readonly spec: StreamSpec;
  readonly onPayload: (p: Uint8Array) => void;
  released: boolean;
}

function fakeTransport(): TapTransport & { readonly streams: FakeStream[] } {
  const streams: FakeStream[] = [];
  return {
    streams,
    openStream: (spec, onPayload) => {
      const s: FakeStream = { spec, onPayload, released: false };
      streams.push(s);
      return {
        streamId: () => streams.indexOf(s),
        release: () => {
          s.released = true;
        },
      };
    },
    onStreamError: () => () => undefined,
    onStreamClosed: () => () => undefined,
  };
}

const nodeOf = (s: FakeStream): EntityId => (s.spec.params as { readonly node: EntityId }).node;

const frame = (v: number): Uint8Array =>
  encodeTapImage({ kind: 'rgba8', w: 2, h: 1, texels: new Uint8ClampedArray([v, v, v, 255, v, v, v, 255]) });

const candidate = (node: EntityId): TapCandidate => ({
  node,
  port: 'out',
  preview: 'thumb',
  selected: false,
  hoveredSince: null,
  graphOutput: false,
  pinned: false,
  areaFraction: 0.1,
  editedAt: null,
});

describe('TapHub bloom budget', () => {
  function setup(costMs: number): {
    readonly clock: FakeClock;
    readonly hub: TapHub;
    readonly transport: ReturnType<typeof fakeTransport>;
    readonly bloomed: { readonly value: number }[];
  } {
    const clock = new FakeClock();
    const bloomed: { readonly value: number }[] = [];
    const compositor = (): BloomCompositor => ({
      supported: true,
      bloom: (image: RgbaImage) => {
        clock.t += costMs;
        bloomed.push({ value: image.texels[0] ?? 0 });
        return Promise.resolve({ width: image.w, height: image.h, close: () => undefined } as unknown as ImageBitmap);
      },
      dispose: () => undefined,
    });
    const hub = new TapHub({ now: clock.now, timers: clock, compositor, snapshots: null });
    const transport = fakeTransport();
    hub.attach(transport);
    hub.setContext({ graph: 'G', instance: null, at: [] });
    return { clock, hub, transport, bloomed };
  }

  it('blooms the latest frame of each live tap within the duty budget and shows it', async () => {
    const { clock, hub, transport, bloomed } = setup(8);
    const nodes = Array.from({ length: 8 }, (_, i) => `N${String(i)}`);
    hub.apply(nodes.map(candidate));
    expect(transport.streams).toHaveLength(8);
    // 1 s of 15 Hz frames on every tap; frame values count up so the latest is identifiable.
    for (let tick = 0; tick < 15; tick += 1) {
      for (const s of transport.streams) s.onPayload(frame(tick));
      await clock.advanceTo((tick + 1) * (1000 / 15));
    }
    await clock.advanceTo(2000);
    // At most a quarter of the main thread: ~2 s · 0.25 / 8 ms ≈ 62 blooms, not 120.
    expect(bloomed.length).toBeLessThanOrEqual(Math.ceil((2000 * BLOOM_DUTY) / 8) + 1);
    // Every tap shows its last frame once the queue drained.
    for (const n of nodes) expect(hub.cache.get(hub.keyOf(n, 'out'))?.live).toBe(true);
    expect(bloomed.at(-1)?.value).toBe(14);
  });

  it('publishes a new snapshot when a node gets its first bitmap (the card swaps its placeholder)', async () => {
    const { clock, hub, transport } = setup(10);
    hub.apply([candidate('A'), candidate('B')]);
    const [a, b] = transport.streams;
    if (a === undefined || b === undefined) throw new Error('no streams');
    let notified = 0;
    hub.subscribe(() => {
      notified += 1;
    });
    const before = hub.getSnapshot();
    a.onPayload(frame(1));
    b.onPayload(frame(2)); // bloomed later, from the budget timer
    await clock.advanceTo(10);
    expect(hub.getSnapshot().filled).toBe(before.filled + 1);
    await clock.advanceTo(1000);
    expect(hub.getSnapshot().filled).toBe(before.filled + 2);
    expect(hub.getSnapshot().open).toBe(before.open);
    // Later frames of a filled node do not re-render every card.
    const n = notified;
    a.onPayload(frame(3));
    await clock.advanceTo(2000);
    expect(notified).toBe(n);
    expect(hub.cache.get(hub.keyOf('A', 'out'))?.at).toBeGreaterThan(1000);
  });

  it('drops a closed tap’s waiting frame and keeps its bitmap paused', async () => {
    const { clock, hub, transport, bloomed } = setup(10);
    hub.apply(['A', 'B'].map(candidate));
    const [a, b] = transport.streams;
    if (a === undefined || b === undefined) throw new Error('no streams');
    a.onPayload(frame(1)); // runs at once
    b.onPayload(frame(2)); // waits for the budget
    expect(bloomed).toHaveLength(1);
    hub.apply([candidate('A')]);
    expect(b.released).toBe(true);
    await clock.advanceTo(1000);
    expect(bloomed).toHaveLength(1);
    expect(hub.cache.get(hub.keyOf('B', 'out'))).toBeUndefined();
    expect(nodeOf(a)).toBe('A');
    hub.dispose();
    expect(clock.pendingTimers).toBe(0);
  });
});
