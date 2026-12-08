import { describe, expect, it } from 'vitest';

import { createFrameScheduler, manualRaf } from './frameScheduler';
import { GestureController, IMPLICIT_IDLE_MS, newGestureId, type SessionMode } from './gestures';
import { LiveBus } from './liveBus';

interface Sent {
  readonly kind: 'request' | 'notify';
  readonly method: string;
  readonly params: unknown;
}

function setup(mode: SessionMode = 'edit', opts: { live?: boolean; beginReply?: unknown } = {}) {
  const raf = manualRaf();
  const scheduler = createFrameScheduler(raf);
  let t = 0;
  const now = () => t;
  const bus = new LiveBus(scheduler, now);
  bus.setSlots({
    epoch: 1,
    slots: [
      { slot: 0, path: '/a', len: 1 },
      { slot: 1, path: '/b', len: 1 },
    ],
  });
  const sent: Sent[] = [];
  const timers: { at: number; cb: () => void; id: number }[] = [];
  let nextTimer = 1;
  let ids = 0;
  const live = { value: opts.live ?? true };
  const gestures = new GestureController({
    transport: {
      request: (method, params) => {
        sent.push({ kind: 'request', method, params });
        if (method === 'gesture.begin') {
          const paths = (params as { paths: string[] }).paths;
          return Promise.resolve(opts.beginReply ?? { owned: paths.map(() => true), preempted: [] });
        }
        return Promise.resolve({});
      },
      notify: (method, params) => {
        if (!live.value) return false;
        sent.push({ kind: 'notify', method, params });
        return true;
      },
    },
    bus,
    scheduler,
    mode: () => mode,
    rttMs: () => 20,
    now,
    newId: () => ++ids,
    setTimer: (cb, ms) => {
      const id = nextTimer++;
      timers.push({ at: t + ms, cb, id });
      return id;
    },
    clearTimer: (h) => {
      const i = timers.findIndex((x) => x.id === h);
      if (i >= 0) timers.splice(i, 1);
    },
  });
  const advance = (ms: number) => {
    t += ms;
    for (const x of timers.filter((x) => x.at <= t)) {
      timers.splice(timers.indexOf(x), 1);
      x.cb();
    }
  };
  const frame = () => {
    raf.step();
  };
  const liveSets = () =>
    sent.filter((s) => s.method === 'live.set').map((s) => (s.params as { items: unknown[] }).items);
  return { gestures, bus, sent, frame, advance, liveSets, live };
}

describe('GestureController', () => {
  it('coalesces pointermoves into one live.set per frame, across multi-touch gestures', () => {
    const { gestures, bus, frame, liveSets } = setup();
    gestures.begin('p1', ['/a'], [0]);
    gestures.begin('p2', ['/b'], [0]);
    for (let i = 1; i <= 5; i++) {
      gestures.update('p1', [i / 10]);
      gestures.update('p2', [i / 20]);
    }
    // Displayed immediately, before any network round-trip.
    expect(bus.readPath('/a')).toBeCloseTo(0.5);
    expect(liveSets()).toEqual([]);
    frame();
    expect(liveSets()).toEqual([
      [
        { path: '/a', value: 0.5 },
        { path: '/b', value: 0.25 },
      ],
    ]);
    frame();
    expect(liveSets()).toHaveLength(1);
    expect(gestures.sender.sent).toBe(1);
  });

  it('edit mode: begin, then end with commit and final values', async () => {
    const { gestures, sent, bus } = setup();
    gestures.begin('p', ['/a'], [0.1]);
    gestures.update('p', [0.7]);
    await Promise.resolve();
    expect(gestures.state('p')).toMatchObject({ kind: 'active', id: 1, owned: [true] });
    gestures.end('p', true);
    expect(sent.map((s) => s.method)).toEqual(['gesture.begin', 'live.set', 'gesture.end']);
    expect(sent[2]?.params).toEqual({ gesture: 1, commit: true, final: { '/a': 0.7 } });
    // Held locally until the readback agrees.
    expect(bus.readPath('/a')).toBeCloseTo(0.7);
    expect(gestures.state('p')).toEqual({ kind: 'idle' });
  });

  it('Escape in edit mode cancels and snaps the value back', () => {
    const { gestures, sent, bus } = setup();
    gestures.begin('p', ['/a'], [0.1]);
    gestures.update('p', [0.7]);
    gestures.end('p', false);
    expect(sent.at(-1)?.params).toEqual({ gesture: 1, commit: false });
    expect(bus.local.has('/a')).toBe(false);
  });

  it('show mode sends no gesture.* and releases live overrides on Escape', () => {
    const { gestures, sent } = setup('show');
    gestures.begin('p', ['/a'], [0.1]);
    gestures.update('p', [0.7]);
    gestures.end('p', false);
    expect(sent.map((s) => s.method)).toEqual(['live.set', 'live.release']);
    expect(sent[1]?.params).toEqual({ path: '/a' });
  });

  it('preemption stops sending that path and drops the override', () => {
    const { gestures, bus, frame, liveSets, advance } = setup();
    gestures.begin('p', ['/a', '/b'], [0, 0]);
    gestures.onPreempted(1, '/a', 42, 'FOH editor');
    expect(gestures.state('p')).toEqual({ kind: 'preempted', id: 1, by: 42, byName: 'FOH editor', path: '/a' });
    expect(bus.local.has('/a')).toBe(false);
    gestures.update('p', [0.9, 0.3]);
    frame();
    expect(liveSets()).toEqual([[{ path: '/b', value: 0.3 }]]);
    advance(2000);
    expect(gestures.state('p').kind).toBe('active');
  });

  it('matches the preempted gesture by id, still accepting 0 from older engines', () => {
    const { gestures } = setup();
    gestures.begin('p', ['/a'], [0]);
    gestures.begin('q', ['/b'], [0]);
    // Another gesture's id on the same path: not ours.
    gestures.onPreempted(99, '/a', 7, 'X');
    expect(gestures.state('p').kind).toBe('active');
    gestures.onPreempted(2, '/b', 7, 'Operator B');
    expect(gestures.state('q')).toMatchObject({ kind: 'preempted', byName: 'Operator B' });
    gestures.onPreempted(0, '/a', 8, 'Legacy');
    expect(gestures.state('p')).toMatchObject({ kind: 'preempted', by: 8, byName: 'Legacy' });
  });

  it('a fully taken drag stays dead until its pointer is released', () => {
    const { gestures, frame, liveSets, advance } = setup();
    gestures.begin('p', ['/a'], [0]);
    gestures.onPreempted(1, '/a', 42, 'FOH editor');
    expect(gestures.wasTaken('p')).toBe(true);
    advance(2000);
    // The holder display is over, but the same drag must not start a new gesture.
    expect(gestures.state('p').kind).toBe('idle');
    expect(gestures.wasTaken('p')).toBe(true);
    gestures.update('p', [0.8]);
    frame();
    expect(liveSets()).toEqual([]);
    gestures.end('p', true);
    expect(gestures.wasTaken('p')).toBe(false);
  });

  it('a begin reply that does not own a path preempts it', async () => {
    const { gestures } = setup('edit', { beginReply: { owned: [false], preempted: [5] } });
    gestures.begin('p', ['/a'], [0]);
    await Promise.resolve();
    await Promise.resolve();
    expect(gestures.state('p')).toMatchObject({ kind: 'preempted', by: 5 });
  });

  it('wheel nudges form one implicit gesture ended after 800 ms idle', () => {
    const { gestures, sent, advance, frame } = setup();
    for (let i = 1; i <= 10; i++) {
      gestures.nudge('wheel', '/a', i / 100, (i - 1) / 100);
      frame();
      advance(100);
    }
    expect(sent.filter((s) => s.method === 'gesture.begin')).toHaveLength(1);
    expect(sent.filter((s) => s.method === 'gesture.end')).toHaveLength(0);
    advance(IMPLICIT_IDLE_MS);
    const ends = sent.filter((s) => s.method === 'gesture.end');
    expect(ends).toHaveLength(1);
    expect(ends[0]?.params).toEqual({ gesture: 1, commit: true, final: { '/a': 0.1 } });
  });

  it('drops live values while disconnected and applies the per-mode disconnect policy', () => {
    const edit = setup('edit', { live: false });
    edit.gestures.begin('p', ['/a'], [0]);
    edit.gestures.update('p', [0.5]);
    edit.frame();
    expect(edit.gestures.sender.dropped).toBe(1);
    edit.gestures.onDisconnected();
    expect(edit.bus.local.has('/a')).toBe(false);

    const show = setup('show');
    show.gestures.begin('p', ['/a'], [0]);
    show.gestures.update('p', [0.5]);
    show.gestures.onDisconnected();
    // Show mode keeps the value (settling) after a disconnect.
    expect(show.bus.local.get('/a')?.value).toBe(0.5);
    expect(show.gestures.state('p')).toEqual({ kind: 'idle' });
  });
});

describe('newGestureId', () => {
  it('returns increasing positive safe integers (u64 on the wire, exact in JSON)', () => {
    const a = newGestureId();
    const b = newGestureId();
    expect(Number.isSafeInteger(a) && a > 0).toBe(true);
    expect(b).toBe(a + 1);
    expect(JSON.parse(JSON.stringify({ gesture: b }))).toEqual({ gesture: b });
  });
});
